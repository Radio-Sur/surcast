import Alert, { type AlertColor } from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import Link from "@mui/material/Link";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { Link as RouterLink } from "react-router-dom";
import { CopyButton } from "@/components/copy-button";
import { ErrorCode, errorMessage } from "@/lib/error-codes";
import { formatDateTime } from "@/lib/format-date-time";
import { Section } from "@/pages/admin/backups/section";
import type { AzuracastNotice, AzuracastNoticeCode, AzuracastReport } from "@/types/azuracast";

const SEVERITIES: Record<AzuracastReport["state"], AlertColor> = {
  completed: "success",
  failed: "error",
  cancelled: "info",
};

const COUNTS = [
  "songs",
  "known_songs",
  "playlists",
  "jingles",
  "program",
  "mounts",
  "streamers",
  "recordings",
  "webhooks",
  "accounts",
  "roles",
  "history",
  "listeners",
] as const;

/** Kinds of audio processing, by their names in the database of AzuraCast. */
const PROCESSORS: Record<string, string> = { nrj: "Liquidsoap", stereo_tool: "Stereo Tool" };

/** Notices by station, those of the server first, and by code, in the order of the server. */
function groupNotices(notices: AzuracastNotice[]) {
  const stations = new Map<string | null, Map<AzuracastNoticeCode, AzuracastNotice[]>>([[null, new Map()]]);
  for (const notice of notices) {
    const codes = stations.get(notice.station) ?? new Map<AzuracastNoticeCode, AzuracastNotice[]>();
    stations.set(notice.station, codes);
    const group = codes.get(notice.code);
    if (group) group.push(notice);
    else codes.set(notice.code, [notice]);
  }
  return [...stations].filter(([, codes]) => codes.size > 0);
}

/** All notices of one code about one station. */
function NoticeItem({ code, notices }: { code: AzuracastNoticeCode; notices: AzuracastNotice[] }) {
  const { t, i18n } = useTranslation("azuracast");
  const describe = ({ name, count }: AzuracastNotice) => {
    if (count === null) return code === "audio_processing" && name ? (PROCESSORS[name] ?? name) : name;
    // Not an amount: these numbers cannot be added up.
    if (code === "jingle_weight") return t("after_every_songs", { name: name ?? "", count }).trim();
    // A single number is in the text already.
    return name && notices.length > 1 ? `${name} (${count.toLocaleString(i18n.language)})` : name;
  };
  const names = notices.map(describe).filter(Boolean).join(", ");
  const count = notices.some((notice) => notice.count !== null)
    ? notices.reduce((sum, notice) => sum + (notice.count ?? 0), 0)
    : undefined;
  const title = t(`notices.${code}.title`, { count });
  return (
    <Typography component="li" variant="body2" sx={{ overflowWrap: "anywhere" }}>
      <Box component="span" sx={{ fontWeight: 600 }}>
        {names ? `${title}: ${names}` : title}
      </Box>
      {" – "}
      {t(`notices.${code}.help`)}
    </Typography>
  );
}

function Notices({ notices }: { notices: AzuracastNotice[] }) {
  const { t } = useTranslation("azuracast");
  return (
    <Box>
      <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
        {t("notices_title")}
      </Typography>
      {groupNotices(notices).map(([station, codes]) => (
        <Box key={station ?? ""} component="section" sx={{ mt: 1.5 }}>
          <Typography variant="subtitle2" component="h4" sx={{ overflowWrap: "anywhere" }}>
            {station ?? t("notices_server")}
          </Typography>
          <Box component="ul" sx={{ m: 0, mt: 0.5, pl: 3, display: "flex", flexDirection: "column", gap: 0.5 }}>
            {[...codes].map(([code, group]) => (
              <NoticeItem key={code} code={code} notices={group} />
            ))}
          </Box>
        </Box>
      ))}
    </Box>
  );
}

export function ImportReport({ report }: { report: AzuracastReport }) {
  const { t, i18n } = useTranslation("azuracast");
  const { state, file_name, error, error_code, finished_at, counts, stations, notices } = report;
  const created = COUNTS.filter((key) => counts[key] > 0);
  // The server cannot count the songs of an import that it did not see end.
  const mayHaveSongs = counts.songs > 0 || error_code === ErrorCode.AZURACAST_INTERRUPTED;
  return (
    <Section title={t("last_title")} detail={formatDateTime(finished_at, i18n.language)}>
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity={SEVERITIES[state]} action={state === "failed" && error && <CopyButton text={error} />}>
          {t(`report_${state}`, { name: file_name })}{" "}
          {state === "failed" && `${errorMessage(error_code, ErrorCode.AZURACAST_FAILED)} `}
          {state !== "completed" && t(mayHaveSongs ? "report_songs_stay" : "report_unchanged")}
        </Alert>
        {created.length > 0 && (
          <Box component="ul" sx={{ display: "flex", flexWrap: "wrap", gap: 1, m: 0, p: 0, listStyle: "none" }}>
            {created.map((key) => (
              <li key={key}>
                <Chip size="small" variant="outlined" label={t(`count_${key}`, { count: counts[key] })} />
              </li>
            ))}
          </Box>
        )}
        {stations.length > 0 && (
          <div>
            <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
              {t("stations_title")}
            </Typography>
            <Box component="ul" sx={{ m: 0, my: 0.5, pl: 3 }}>
              {stations.map(({ id, name }) => (
                <Typography key={id} component="li" sx={{ overflowWrap: "anywhere" }}>
                  <Link component={RouterLink} to={`/stations/${id}`}>
                    {name}
                  </Link>
                </Typography>
              ))}
            </Box>
            <Typography variant="body2" color="text.secondary">
              {t("stations_stopped")}
            </Typography>
          </div>
        )}
        {notices.length > 0 && <Notices notices={notices} />}
      </Box>
    </Section>
  );
}
