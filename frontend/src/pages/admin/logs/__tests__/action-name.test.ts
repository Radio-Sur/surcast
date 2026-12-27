import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { expect, it } from "vitest";
import i18n from "@/i18n";
import en from "@/i18n/en/logs.json";
import pl from "@/i18n/pl/logs.json";
import { actionName } from "../action-name";

const DOCS = path.resolve(process.cwd(), "../backend/static");
/**
 * The backend does not record them, see `NOT_CHANGES` in logs/audit.rs. Renewing a session is no sign-in, and what
 * DJs do on their page after signing in changes nothing in the panel.
 */
const NOT_RECORDED =
  /\/(count|preview|conflicts|assist)$|^POST (admin\/icecast\/test|auth\/refresh|dj\/(logout|jingles\/(play|stop)))$/;

it("has a name for every documented change in both languages", () => {
  const areas = readdirSync(`${DOCS}/openapi`).filter((name) => name.endsWith(".json"));
  const files = ["openapi.json", ...areas.map((name) => `openapi/${name}`)];
  const changes = files.flatMap((name) => {
    const { paths } = JSON.parse(readFileSync(path.join(DOCS, name), "utf8")) as { paths: Record<string, object> };
    return Object.entries(paths).flatMap(([route, operations]) =>
      Object.keys(operations)
        .filter((method) => ["post", "put", "patch", "delete"].includes(method))
        .map((method) => `${method.toUpperCase()} ${route.slice(1)}`),
    );
  });
  expect(changes.length).toBeGreaterThan(40);
  const wanted = changes.filter((change) => !NOT_RECORDED.test(change));
  expect(wanted.filter((change) => !(change in en.actions))).toEqual([]);
  expect(wanted.filter((change) => !(change in pl.actions))).toEqual([]);
});

it("falls back to the route when there is no name", () => {
  const t = i18n.getFixedT("en", "logs");
  expect(actionName(t, { method: "DELETE", route: "/api/stations/{id}" })).toBe("Delete station");
  expect(actionName(t, { method: "PUT", route: "/api/something/{id}" })).toBe("Change: something/{id}");
});
