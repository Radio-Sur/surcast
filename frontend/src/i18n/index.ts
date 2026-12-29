import i18n from "i18next";
import LanguageDetector from "i18next-browser-languagedetector";
import { initReactI18next } from "react-i18next";
import enApiKeys from "./en/api-keys.json";
import enArtists from "./en/artists.json";
import enAuth from "./en/auth.json";
import enAutoDj from "./en/auto-dj.json";
import enAzuracast from "./en/azuracast.json";
import enAzuracastSelection from "./en/azuracast-selection.json";
import enBackups from "./en/backups.json";
import enCalendar from "./en/calendar.json";
import enCampaigns from "./en/campaigns.json";
import enCommon from "./en/common.json";
import enDashboard from "./en/dashboard.json";
import enDj from "./en/dj.json";
import enDuplicates from "./en/duplicates.json";
import enEmergency from "./en/emergency.json";
import enErrors from "./en/errors.json";
import enFiles from "./en/files.json";
import enHttps from "./en/https.json";
import enJingles from "./en/jingles.json";
import enLive from "./en/live.json";
import enLogs from "./en/logs.json";
import enMasterMe from "./en/master-me.json";
import enMounts from "./en/mounts.json";
import enNav from "./en/nav.json";
import enPlaylists from "./en/playlists.json";
import enProgramRecording from "./en/program-recording.json";
import enSchedule from "./en/schedule.json";
import enSessions from "./en/sessions.json";
import enSettings from "./en/settings.json";
import enShows from "./en/shows.json";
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
import plArtists from "./pl/artists.json";
import plAuth from "./pl/auth.json";
import plAutoDj from "./pl/auto-dj.json";
import plAzuracast from "./pl/azuracast.json";
import plAzuracastSelection from "./pl/azuracast-selection.json";
import plBackups from "./pl/backups.json";
import plCalendar from "./pl/calendar.json";
import plCampaigns from "./pl/campaigns.json";
import plCommon from "./pl/common.json";
import plDashboard from "./pl/dashboard.json";
import plDj from "./pl/dj.json";
import plDuplicates from "./pl/duplicates.json";
import plEmergency from "./pl/emergency.json";
import plErrors from "./pl/errors.json";
import plFiles from "./pl/files.json";
import plHttps from "./pl/https.json";
import plJingles from "./pl/jingles.json";
import plLive from "./pl/live.json";
import plLogs from "./pl/logs.json";
import plMasterMe from "./pl/master-me.json";
import plMounts from "./pl/mounts.json";
import plNav from "./pl/nav.json";
import plPlaylists from "./pl/playlists.json";
import plProgramRecording from "./pl/program-recording.json";
import plSchedule from "./pl/schedule.json";
import plSessions from "./pl/sessions.json";
import plSettings from "./pl/settings.json";
import plShows from "./pl/shows.json";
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
    artists: enArtists,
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
    duplicates: enDuplicates,
    dj: enDj,
    emergency: enEmergency,
    errors: enErrors,
    stats: enStats,
    system: enSystem,
    tts: enTts,
    "tts-rules": enTtsRules,
    "auto-dj": enAutoDj,
    azuracast: enAzuracast,
    "azuracast-selection": enAzuracastSelection,
    backups: enBackups,
    calendar: enCalendar,
    campaigns: enCampaigns,
    https: enHttps,
    jingles: enJingles,
    logs: enLogs,
    "program-recording": enProgramRecording,
    sessions: enSessions,
    shows: enShows,
    "stereo-tool": enStereoTool,
    "master-me": enMasterMe,
    "two-factor": enTwoFactor,
    webhooks: enWebhooks,
  },
  pl: {
    common: plCommon,
    nav: plNav,
    artists: plArtists,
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
    duplicates: plDuplicates,
    dj: plDj,
    emergency: plEmergency,
    errors: plErrors,
    stats: plStats,
    system: plSystem,
    tts: plTts,
    "tts-rules": plTtsRules,
    "auto-dj": plAutoDj,
    azuracast: plAzuracast,
    "azuracast-selection": plAzuracastSelection,
    backups: plBackups,
    calendar: plCalendar,
    campaigns: plCampaigns,
    https: plHttps,
    jingles: plJingles,
    logs: plLogs,
    "program-recording": plProgramRecording,
    sessions: plSessions,
    shows: plShows,
    "stereo-tool": plStereoTool,
    "master-me": plMasterMe,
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
