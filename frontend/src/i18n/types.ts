import type enApiKeys from "./en/api-keys.json";
import type enAuth from "./en/auth.json";
import type enAutoDj from "./en/auto-dj.json";
import type enBackups from "./en/backups.json";
import type enCalendar from "./en/calendar.json";
import type enCampaigns from "./en/campaigns.json";
import type enCommon from "./en/common.json";
import type enDashboard from "./en/dashboard.json";
import type enDj from "./en/dj.json";
import type enDuplicates from "./en/duplicates.json";
import type enEmergency from "./en/emergency.json";
import type enErrors from "./en/errors.json";
import type enFiles from "./en/files.json";
import type enHttps from "./en/https.json";
import type enJingles from "./en/jingles.json";
import type enLive from "./en/live.json";
import type enLogs from "./en/logs.json";
import type enMounts from "./en/mounts.json";
import type enNav from "./en/nav.json";
import type enPlaylists from "./en/playlists.json";
import type enProgramRecording from "./en/program-recording.json";
import type enSchedule from "./en/schedule.json";
import type enSessions from "./en/sessions.json";
import type enSettings from "./en/settings.json";
import type enSongs from "./en/songs.json";
import type enStations from "./en/stations.json";
import type enStats from "./en/stats.json";
import type enStereoTool from "./en/stereo-tool.json";
import type enSystem from "./en/system.json";
import type enTts from "./en/tts.json";
import type enTtsRules from "./en/tts-rules.json";
import type enTwoFactor from "./en/two-factor.json";
import type enUsers from "./en/users.json";
import type enWebhooks from "./en/webhooks.json";

export type TranslationResources = {
  common: typeof enCommon;
  nav: typeof enNav;
  auth: typeof enAuth;
  songs: typeof enSongs;
  files: typeof enFiles;
  stations: typeof enStations;
  mounts: typeof enMounts;
  live: typeof enLive;
  schedule: typeof enSchedule;
  settings: typeof enSettings;
  playlists: typeof enPlaylists;
  "api-keys": typeof enApiKeys;
  users: typeof enUsers;
  dashboard: typeof enDashboard;
  duplicates: typeof enDuplicates;
  dj: typeof enDj;
  emergency: typeof enEmergency;
  errors: typeof enErrors;
  stats: typeof enStats;
  system: typeof enSystem;
  tts: typeof enTts;
  "tts-rules": typeof enTtsRules;
  "auto-dj": typeof enAutoDj;
  backups: typeof enBackups;
  calendar: typeof enCalendar;
  campaigns: typeof enCampaigns;
  https: typeof enHttps;
  jingles: typeof enJingles;
  logs: typeof enLogs;
  "program-recording": typeof enProgramRecording;
  sessions: typeof enSessions;
  "stereo-tool": typeof enStereoTool;
  "two-factor": typeof enTwoFactor;
  webhooks: typeof enWebhooks;
};

declare module "i18next" {
  interface CustomTypeOptions {
    resources: TranslationResources;
    returnNull: false;
  }
}
