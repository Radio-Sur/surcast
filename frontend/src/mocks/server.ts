import { setupServer } from "msw/node";
import { apiKeysHandlers } from "./handlers/api-keys";
import { authHandlers } from "./handlers/auth";
import { filesHandlers } from "./handlers/files";
import { icecastHandlers } from "./handlers/icecast";
import { listenersHandlers } from "./handlers/listeners";
import { liveHandlers } from "./handlers/live";
import { mountsHandlers } from "./handlers/mounts";
import { playlistsHandlers } from "./handlers/playlists";
import { rolesHandlers } from "./handlers/roles";
import { scheduleHandlers } from "./handlers/schedule";
import { songsHandlers } from "./handlers/songs";
import { stationsHandlers } from "./handlers/stations";
import { statsHandlers } from "./handlers/stats";
import { streamHandlers } from "./handlers/stream";
import { ttsHandlers } from "./handlers/tts";
import { usersHandlers } from "./handlers/users";

export const server = setupServer(
  ...authHandlers,
  ...stationsHandlers,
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
);
