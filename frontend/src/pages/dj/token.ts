import { STORAGE_KEYS } from "@/lib/constants";

const CHANGED = "surcast-dj-token-changed";

/** Whether the server ended the last session, not the DJ. */
let ended = false;

function changed() {
  window.dispatchEvent(new Event(CHANGED));
}

/** The token of the DJ page. The panel has its own, so both can be signed in in one browser. */
export const djToken = {
  get: () => localStorage.getItem(STORAGE_KEYS.DJ_TOKEN),
  set: (token: string) => {
    ended = false;
    localStorage.setItem(STORAGE_KEYS.DJ_TOKEN, token);
    changed();
  },
  clear: () => {
    ended = false;
    localStorage.removeItem(STORAGE_KEYS.DJ_TOKEN);
    changed();
  },
  expire: () => {
    ended = true;
    localStorage.removeItem(STORAGE_KEYS.DJ_TOKEN);
    changed();
  },
  hasEnded: () => ended,
  subscribe: (listener: () => void) => {
    window.addEventListener(CHANGED, listener);
    window.addEventListener("storage", listener);
    return () => {
      window.removeEventListener(CHANGED, listener);
      window.removeEventListener("storage", listener);
    };
  },
};
