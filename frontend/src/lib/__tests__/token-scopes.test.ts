import { describe, expect, it } from "vitest";
import { levelOf, presetOf, presetScopes, withLevel } from "@/lib/token-scopes";
import type { Scope } from "@/types/api-keys";

const USABLE: Scope[] = ["metadata:read", "queue:read", "queue:write", "library:read"];

describe("token scopes", () => {
  it("keeps the right to delete apart from changing the library", () => {
    const both: Scope[] = ["library:write", "library:delete"];
    expect(withLevel(both, "library", "read")).toEqual(["library:delete", "library:read"]);
    expect(withLevel(both, "library", "none")).toEqual([]);
    // Editing a token that may only delete must not let it change anything.
    expect(levelOf(["library:delete"], "library")).toBe("read");
  });

  it("changes one area only", () => {
    expect(withLevel(["queue:write", "live:read"], "queue", "none")).toEqual(["live:read"]);
  });

  it("recognizes presets by what the account can use", () => {
    const read = presetScopes("read", USABLE);
    expect(read).toEqual(["metadata:read", "queue:read", "library:read"]);
    expect(presetOf(read, USABLE)).toBe("read");
    expect(presetOf(["library:read", "metadata:read", "queue:read"], USABLE)).toBe("read");
    expect(presetOf(["metadata:read"], USABLE)).toBe("metadata");
    expect(presetOf(null, USABLE)).toBe("everything");
    expect(presetOf(["metadata:read", "queue:write"], USABLE)).toBe("custom");
  });
});
