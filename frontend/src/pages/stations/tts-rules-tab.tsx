import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import { useTranslation } from "react-i18next";
import { useDeleteTtsRule, useSaveTtsRule, useTtsRules, useTtsTemplateOptions } from "@/hooks/use-tts";
import type { Playlist } from "@/types";
import type { TtsRule } from "@/types/tts";
import { RuleList } from "./rule-list";
import { TtsRuleDialog } from "./tts-rule-dialog";

export function TtsRulesTab({ stationId, playlists }: { stationId: string; playlists: Playlist[] }) {
  const { t } = useTranslation("tts-rules");
  const { data: templates } = useTtsTemplateOptions(stationId);
  const templateName = (rule: TtsRule) => templates?.find((template) => template.id === rule.template_id)?.name ?? "…";

  return (
    <RuleList
      query={useTtsRules(stationId)}
      playlists={playlists}
      save={useSaveTtsRule(stationId)}
      remove={useDeleteTtsRule(stationId)}
      texts={{
        title: t("rules_title"),
        hint: t("rules_hint"),
        empty: t("rules_empty"),
        emptyHint: t("rules_empty_hint"),
        deleteMessage: (name) => t("delete_message", { name }),
      }}
      icon={<RecordVoiceOver />}
      fallbackName={templateName}
      details={(rule) =>
        t("rule_details", {
          template: templateName(rule),
          pregenerate:
            rule.pregenerate === "songs_ahead"
              ? t("summary_pregenerate_songs_ahead", { count: rule.pregenerate_songs })
              : t(`summary_pregenerate_${rule.pregenerate}`),
        })
      }
      renderDialog={(rule, onClose) => (
        <TtsRuleDialog stationId={stationId} playlists={playlists} rule={rule} onClose={onClose} />
      )}
    />
  );
}
