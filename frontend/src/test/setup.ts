import "@testing-library/jest-dom/vitest";
import { afterAll, afterEach, beforeAll, vi } from "vitest";
import { resetAuthState } from "@/mocks/handlers/auth";
import { resetAutoDjState } from "@/mocks/handlers/auto-dj";
import { resetAzuracastState } from "@/mocks/handlers/azuracast";
import { resetBackupsState } from "@/mocks/handlers/backups";
import { resetCampaignsState } from "@/mocks/handlers/campaigns";
import { resetEmergencyState } from "@/mocks/handlers/emergency";
import { resetHolidaysState } from "@/mocks/handlers/holidays";
import { resetIcecastState } from "@/mocks/handlers/icecast";
import { resetJinglesState } from "@/mocks/handlers/jingles";
import { resetLiveState } from "@/mocks/handlers/live";
import { resetLogsState } from "@/mocks/handlers/logs";
import { resetMasterMeState } from "@/mocks/handlers/master-me";
import { resetMountsState } from "@/mocks/handlers/mounts";
import { resetProgramRecordingState } from "@/mocks/handlers/program-recording";
import { seedRoles } from "@/mocks/handlers/roles";
import { resetScheduleState } from "@/mocks/handlers/schedule";
import { resetStereoToolState } from "@/mocks/handlers/stereo-tool";
import { resetTtsState } from "@/mocks/handlers/tts";
import { resetTwoFactorState } from "@/mocks/handlers/two-factor";
import { seedUsers } from "@/mocks/handlers/users";
import { resetWebState } from "@/mocks/handlers/web";
import { resetWebhooksState } from "@/mocks/handlers/webhooks";
import { server } from "@/mocks/server";

Object.defineProperty(window, "matchMedia", {
  writable: true,
  value: (query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  }),
});

Object.defineProperty(window, "localStorage", {
  value: (() => {
    let store: Record<string, string> = {};
    return {
      getItem: (key: string) => store[key] ?? null,
      setItem: (key: string, value: string) => {
        store[key] = value;
      },
      removeItem: (key: string) => {
        delete store[key];
      },
      clear: () => {
        store = {};
      },
      get length() {
        return Object.keys(store).length;
      },
      key: (i: number) => Object.keys(store)[i] ?? null,
    };
  })(),
});

class MockWebSocket extends EventTarget {
  static instances: MockWebSocket[] = [];
  static OPEN = 1;
  static CONNECTING = 0;
  static CLOSING = 2;
  static CLOSED = 3;
  onopen: (() => void) | null = null;
  onclose: ((e: { code: number }) => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  readyState = 1;
  sentCommands: string[] = [];

  constructor(public url: string) {
    super();
    MockWebSocket.instances.push(this);
    Promise.resolve().then(() => {
      this.onopen?.();
      this.dispatchEvent(new Event("open"));
    });
  }

  send(data: string) {
    this.sentCommands.push(data);
    const parsed = JSON.parse(data);
    if (parsed.type === "auth") {
      Promise.resolve().then(() => this.onmessage?.({ data: JSON.stringify({ type: "auth_ok" }) }));
    }
  }

  close() {
    this.readyState = 3;
  }
}

vi.stubGlobal("WebSocket", MockWebSocket);

beforeAll(() => server.listen({ onUnhandledRequest: "warn" }));
afterEach(() => {
  server.resetHandlers();
  resetAuthState();
  resetIcecastState();
  resetTtsState();
  seedUsers();
  seedRoles();
  resetMountsState();
  resetLiveState();
  resetEmergencyState();
  resetHolidaysState();
  resetProgramRecordingState();
  resetWebhooksState();
  resetWebState();
  resetTwoFactorState();
  resetStereoToolState();
  resetMasterMeState();
  resetLogsState();
  resetJinglesState();
  resetCampaignsState();
  resetBackupsState();
  resetAzuracastState();
  resetAutoDjState();
  resetScheduleState();
});
afterAll(() => server.close());
