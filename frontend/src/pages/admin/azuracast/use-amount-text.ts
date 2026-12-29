import { useTranslation } from "react-i18next";
import { formatBytes } from "@/lib/format-bytes";
import type { Amount } from "./selection";

/** Puts into words how many songs there are and how much space they take, as far as it is known. */
export function useAmountText() {
  const { t } = useTranslation("azuracast-selection");
  return ({ songs, bytes, exact }: Amount) => {
    const count = t("songs", { count: songs });
    const size = formatBytes(bytes);
    if (exact) return `${count}, ${size}`;
    return `${t("at_most", { value: count })}, ${bytes > 0 ? t("at_least", { value: size }) : t("size_unknown")}`;
  };
}
