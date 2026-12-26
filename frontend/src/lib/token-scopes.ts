import type { Scope } from "@/types/api-keys";

export type ScopeLevel = "none" | "read" | "write";

/**
 * The areas a token can be limited to and what can be chosen there. Metadata is
 * missing, because every token can read it.
 */
export const SCOPE_AREAS = [
  { name: "playback", levels: ["none", "write"] },
  { name: "queue", levels: ["none", "read", "write"] },
  { name: "stations", levels: ["none", "read", "write"] },
  { name: "programming", levels: ["none", "read", "write"] },
  { name: "library", levels: ["none", "read", "write"] },
  { name: "playlists", levels: ["none", "read", "write"] },
  { name: "mounts", levels: ["none", "read", "write"] },
  { name: "live", levels: ["none", "read", "write"] },
  { name: "recordings", levels: ["none", "read", "write"] },
  { name: "reports", levels: ["none", "read"] },
  { name: "webhooks", levels: ["none", "read", "write"] },
  { name: "system", levels: ["none", "read", "write"] },
] as const satisfies { name: string; levels: ScopeLevel[] }[];

export type ScopeArea = (typeof SCOPE_AREAS)[number]["name"];

/** The scope behind a choice. `none` has none. */
export function scopeOf(area: ScopeArea, level: ScopeLevel): Scope | null {
  return level === "none" ? null : (`${area}:${level}` as Scope);
}

/** Changing includes reading, and so does deleting. */
export function levelOf(scopes: Scope[], area: ScopeArea): ScopeLevel {
  if (scopes.includes(`${area}:write` as Scope)) return "write";
  return scopes.some((scope) => scope.startsWith(`${area}:`)) ? "read" : "none";
}

/** Playback cannot be read, so changing it has a name of its own. */
export function levelLabel(area: ScopeArea, level: ScopeLevel): ScopeLevel | "control" {
  return area === "playback" && level === "write" ? "control" : level;
}

/** Deleting stays chosen, except that it makes no sense without the library. */
export function withLevel(scopes: Scope[], area: ScopeArea, level: ScopeLevel): Scope[] {
  const others = scopes.filter(
    (scope) => !scope.startsWith(`${area}:`) || (scope === "library:delete" && level !== "none"),
  );
  const chosen = scopeOf(area, level);
  return chosen ? [...others, chosen] : others;
}

export type Preset = "metadata" | "read" | "everything" | "custom";

const METADATA: Scope[] = ["metadata:read"];

/** What a preset stands for on an account that can use these scopes. */
export function presetScopes(preset: Exclude<Preset, "custom">, usable: Scope[]): Scope[] | null {
  if (preset === "everything") return null;
  return preset === "metadata" ? METADATA : usable.filter((scope) => scope.endsWith(":read"));
}

function sameScopes(a: Scope[], b: Scope[]): boolean {
  return a.length === b.length && a.every((scope) => b.includes(scope));
}

export function presetOf(scopes: Scope[] | null, usable: Scope[]): Preset {
  if (scopes === null) return "everything";
  if (sameScopes(scopes, METADATA)) return "metadata";
  return sameScopes(scopes, presetScopes("read", usable) ?? []) ? "read" : "custom";
}
