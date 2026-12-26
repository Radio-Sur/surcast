import i18n from "i18next";
import LanguageDetector from "i18next-browser-languagedetector";
import { initReactI18next } from "react-i18next";
import enApiKeys from "./en/api-keys.json";
import enAuth from "./en/auth.json";
import enAutoDj from "./en/auto-dj.json";
import enBackups from "./en/backups.json";
import enCommon from "./en/common.json";
import enDashboard from "./en/dashboard.json";
import enErrors from "./en/errors.json";
import enFiles from "./en/files.json";
import enHttps from "./en/https.json";
import enJingles from "./en/jingles.json";
import enLive from "./en/live.json";
import enLogs from "./en/logs.json";
import enMounts from "./en/mounts.json";
import enNav from "./en/nav.json";
import enPlaylists from "./en/playlists.json";
import enSchedule from "./en/schedule.json";
import enSettings from "./en/settings.json";
import enSongs from "./en/songs.json";
import enStations from "./en/stations.json";
import enStats from "./en/stats.json";
import enStereoTool from "./en/stereo-tool.json";
import enSystem from "./en/system.json";
import enTts from "./en/tts.json";
import enTtsRules from "./en/tts-rules.json";
import enTwoFactor from "./en/two-factor.json";
import enUsers from "./en/users.json";
import enWebhooks from "./en/webhooks.json";
import plApiKeys from "./pl/api-keys.json";
import plAuth from "./pl/auth.json";
import plAutoDj from "./pl/auto-dj.json";
import plBackups from "./pl/backups.json";
import plCommon from "./pl/common.json";
import plDashboard from "./pl/dashboard.json";
import plErrors from "./pl/errors.json";
import plFiles from "./pl/files.json";
import plHttps from "./pl/https.json";
import plJingles from "./pl/jingles.json";
import plLive from "./pl/live.json";
import plLogs from "./pl/logs.json";
import plMounts from "./pl/mounts.json";
import plNav from "./pl/nav.json";
import plPlaylists from "./pl/playlists.json";
import plSchedule from "./pl/schedule.json";
import plSettings from "./pl/settings.json";
import plSongs from "./pl/songs.json";
import plStations from "./pl/stations.json";
import plStats from "./pl/stats.json";
import plStereoTool from "./pl/stereo-tool.json";
import plSystem from "./pl/system.json";
import plTts from "./pl/tts.json";
import plTtsRules from "./pl/tts-rules.json";
import plTwoFactor from "./pl/two-factor.json";
import plUsers from "./pl/users.json";
import plWebhooks from "./pl/webhooks.json";

const resources = {
  en: {
    common: enCommon,
    nav: enNav,
    auth: enAuth,
    songs: enSongs,
    files: enFiles,
    stations: enStations,
    mounts: enMounts,
    live: enLive,
    schedule: enSchedule,
    settings: enSettings,
    playlists: enPlaylists,
    "api-keys": enApiKeys,
    users: enUsers,
    dashboard: enDashboard,
    errors: enErrors,
    stats: enStats,
    system: enSystem,
    tts: enTts,
    "tts-rules": enTtsRules,
    "auto-dj": enAutoDj,
    backups: enBackups,
    https: enHttps,
    jingles: enJingles,
    logs: enLogs,
    "stereo-tool": enStereoTool,
    "two-factor": enTwoFactor,
    webhooks: enWebhooks,
  },
  pl: {
    common: plCommon,
    nav: plNav,
    auth: plAuth,
    songs: plSongs,
    files: plFiles,
    stations: plStations,
    mounts: plMounts,
    live: plLive,
    schedule: plSchedule,
    settings: plSettings,
    playlists: plPlaylists,
    "api-keys": plApiKeys,
    users: plUsers,
    dashboard: plDashboard,
    errors: plErrors,
    stats: plStats,
    system: plSystem,
    tts: plTts,
    "tts-rules": plTtsRules,
    "auto-dj": plAutoDj,
    backups: plBackups,
    https: plHttps,
    jingles: plJingles,
    logs: plLogs,
    "stereo-tool": plStereoTool,
    "two-factor": plTwoFactor,
    webhooks: plWebhooks,
  },
};

i18n
  .use(LanguageDetector)
  .use(initReactI18next)
  .init({
    resources,
    fallbackLng: "en",
    defaultNS: "common",
    interpolation: {
      escapeValue: false,
    },
    returnNull: false,
  });

export default i18n;
