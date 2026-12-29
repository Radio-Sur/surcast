import { setupServer } from "msw/node";
import { apiKeysHandlers } from "./handlers/api-keys";
import { artistsHandlers } from "./handlers/artists";
import { authHandlers } from "./handlers/auth";
import { autoDjHandlers } from "./handlers/auto-dj";
import { azuracastHandlers } from "./handlers/azuracast";
import { backupsHandlers } from "./handlers/backups";
import { campaignsHandlers } from "./handlers/campaigns";
import { emergencyHandlers } from "./handlers/emergency";
import { filesHandlers } from "./handlers/files";
import { holidaysHandlers } from "./handlers/holidays";
import { icecastHandlers } from "./handlers/icecast";
import { jinglesHandlers } from "./handlers/jingles";
import { listenersHandlers } from "./handlers/listeners";
import { liveHandlers } from "./handlers/live";
import { logsHandlers } from "./handlers/logs";
import { masterMeHandlers } from "./handlers/master-me";
import { mountsHandlers } from "./handlers/mounts";
import { playlistsHandlers } from "./handlers/playlists";
import { programRecordingHandlers } from "./handlers/program-recording";
import { rolesHandlers } from "./handlers/roles";
import { scheduleHandlers } from "./handlers/schedule";
import { songsHandlers } from "./handlers/songs";
import { stationsHandlers } from "./handlers/stations";
import { statsHandlers } from "./handlers/stats";
import { stereoToolHandlers } from "./handlers/stereo-tool";
import { streamHandlers } from "./handlers/stream";
import { ttsHandlers } from "./handlers/tts";
import { twoFactorHandlers } from "./handlers/two-factor";
import { usersHandlers } from "./handlers/users";
import { webHandlers } from "./handlers/web";
import { webhooksHandlers } from "./handlers/webhooks";

export const server = setupServer(
  ...authHandlers,
  ...stationsHandlers,
  ...artistsHandlers,
  ...songsHandlers,
  ...filesHandlers,
  ...playlistsHandlers,
  ...scheduleHandlers,
  ...usersHandlers,
  ...rolesHandlers,
  ...apiKeysHandlers,
  ...icecastHandlers,
  ...listenersHandlers,
  ...statsHandlers,
  ...streamHandlers,
  ...ttsHandlers,
  ...mountsHandlers,
  ...liveHandlers,
  ...emergencyHandlers,
  ...holidaysHandlers,
  ...programRecordingHandlers,
  ...webhooksHandlers,
  ...webHandlers,
  ...twoFactorHandlers,
  ...stereoToolHandlers,
  ...masterMeHandlers,
  ...logsHandlers,
  ...jinglesHandlers,
  ...campaignsHandlers,
  ...backupsHandlers,
  ...azuracastHandlers,
  ...autoDjHandlers,
);
