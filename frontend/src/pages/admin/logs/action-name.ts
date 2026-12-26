import type { TFunction } from "i18next";
import type { AuditEntry } from "@/types/logs";

/** What a request does, in words. Routes without a translation are shown as they are. */
export function actionName(t: TFunction<"logs">, { method, route }: Pick<AuditEntry, "method" | "route">): string {
  const path = route.replace(/^\/api\//, "");
  const translate = t as (key: string, options: Record<string, string>) => string;
  return translate(`actions.${method} ${path}`, {
    defaultValue: translate(`other_actions.${method}`, { route: path }),
  });
}
