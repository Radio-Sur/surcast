import { useTranslation } from "react-i18next";
import { useSaveWebSettings } from "@/hooks/use-web-settings";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { WebSettings, WebSettingsUpdate } from "@/types/web";

/** Saves a part of the settings and says what became of it. */
export function useSave(settings: WebSettings) {
  const { t } = useTranslation("https");
  const { showError, showSnackbar } = useSnackbar();
  const mutation = useSaveWebSettings();

  const save = (update: WebSettingsUpdate, onSaved?: (saved: WebSettings) => void) =>
    mutation.mutate(update, {
      onSuccess: (saved) => {
        // The server gives up a redirect that may lead nowhere now.
        const lost = settings.redirect_to_https && !saved.redirect_to_https && update.redirect_to_https === undefined;
        showSnackbar(t(lost ? "saved_without_redirect" : "saved"), lost ? "info" : "success");
        onSaved?.(saved);
      },
      onError: (error) => reportHttpError(showError, error, "Failed to save the web settings"),
    });

  return { save, saving: mutation.isPending };
}
