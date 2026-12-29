import type { SvgIconComponent } from "@mui/icons-material";
import ArticleIcon from "@mui/icons-material/Article";
import BackupIcon from "@mui/icons-material/Backup";
import Dashboard from "@mui/icons-material/Dashboard";
import Folder from "@mui/icons-material/Folder";
import GraphicEqIcon from "@mui/icons-material/GraphicEq";
import HttpsIcon from "@mui/icons-material/Https";
import LibraryMusic from "@mui/icons-material/LibraryMusic";
import People from "@mui/icons-material/People";
import PlaylistPlay from "@mui/icons-material/PlaylistPlay";
import Radio from "@mui/icons-material/Radio";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Settings from "@mui/icons-material/Settings";
import Tune from "@mui/icons-material/Tune";
import WebhookIcon from "@mui/icons-material/Webhook";
import { matchPath } from "react-router-dom";
import type { AccountAccess } from "@/hooks/use-permissions";
import type enNav from "@/i18n/en/nav.json";

interface Page {
  /** Covers everything below it, except for `/`. */
  path: string;
  /** Another page that belongs to it and has no menu entry of its own. */
  alsoPath?: string;
  allowed: (access: AccountAccess) => boolean;
}

export interface NavItem extends Page {
  icon: SvgIconComponent;
  label: keyof typeof enNav;
}

const everyone = () => true;

export const MAIN_NAV: NavItem[] = [
  { path: "/", icon: Dashboard, label: "dashboard", allowed: everyone },
  {
    path: "/stations",
    icon: Radio,
    label: "stations",
    allowed: ({ can }) => can("station.view") || can("stations.create"),
  },
  { path: "/songs", icon: LibraryMusic, label: "music", allowed: ({ can }) => can("library.view") },
  { path: "/files", icon: Folder, label: "files", allowed: ({ can }) => can("library.view") },
  {
    path: "/playlists",
    icon: PlaylistPlay,
    label: "playlists",
    allowed: ({ can }) => can("playlist.view") || can("playlists.create"),
  },
  { path: "/users", icon: People, label: "users", allowed: ({ isAdmin }) => isAdmin },
];

export const ADMIN_NAV: NavItem[] = [
  {
    path: "/admin/icecast",
    icon: Settings,
    label: "icecast",
    // Demo accounts get a read-only view.
    allowed: ({ can, isDemo }) => can("system.settings") || isDemo,
  },
  { path: "/admin/settings", icon: Tune, label: "system", allowed: ({ can }) => can("system.settings") },
  { path: "/admin/tts", icon: RecordVoiceOver, label: "tts", allowed: ({ isAdmin }) => isAdmin },
  { path: "/admin/https", icon: HttpsIcon, label: "https", allowed: ({ can }) => can("system.settings") },
  { path: "/admin/webhooks", icon: WebhookIcon, label: "webhooks", allowed: ({ can }) => can("system.settings") },
  {
    path: "/admin/backups",
    alsoPath: "/admin/azuracast",
    icon: BackupIcon,
    label: "backups",
    allowed: ({ isAdmin }) => isAdmin,
  },
  { path: "/admin/stereo-tool", icon: GraphicEqIcon, label: "stereo_tool", allowed: ({ isAdmin }) => isAdmin },
  { path: "/admin/logs", icon: ArticleIcon, label: "logs", allowed: ({ isAdmin }) => isAdmin },
];

export const ACCOUNT_PAGE: Page = { path: "/account", allowed: ({ isDemo }) => !isDemo };

const PAGES: Page[] = [...MAIN_NAV, ...ADMIN_NAV, ACCOUNT_PAGE];

export function isWithin({ path, alsoPath }: Page, pathname: string): boolean {
  return (
    matchPath({ path, end: path === "/" }, pathname) !== null ||
    (alsoPath !== undefined && matchPath({ path: alsoPath, end: false }, pathname) !== null)
  );
}

/** Pages missing from the lists above are closed to everyone. */
export function canOpen(pathname: string, access: AccountAccess): boolean {
  return PAGES.some((page) => isWithin(page, pathname) && page.allowed(access));
}
