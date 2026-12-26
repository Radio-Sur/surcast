import type { HttpHandler } from "msw";

export const logsHandlers: HttpHandler[] = [];

export function resetLogsState() {}
