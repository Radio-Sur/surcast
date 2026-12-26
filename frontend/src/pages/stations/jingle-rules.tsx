import Campaign from "@mui/icons-material/Campaign";
import { useTranslation } from "react-i18next";
import { useDeleteJingleRule, useJingleRules, useSaveJingleRule } from "@/hooks/use-jingles";
import type { Playlist } from "@/types";
import type { JingleRule, JingleSet } from "@/types/jingles";
import { JingleRuleDialog } from "./jingle-rule-dialog";
import { RuleList } from "./rule-list";

export function JingleRules({
  stationId,
  playlists,
  sets,
}: {
  stationId: string;
  playlists: Playlist[];
  sets: JingleSet[];
}) {
  const { t } = useTranslation("jingles");
  const setOf = (rule: JingleRule) => sets.find((set) => set.id === rule.set_id);
  const setName = (rule: JingleRule) => setOf(rule)?.name ?? "…";

  return (
    <RuleList
      query={useJingleRules(stationId)}
      playlists={playlists}
      save={useSaveJingleRule(stationId)}
      remove={useDeleteJingleRule(stationId)}
      texts={{
        title: t("rules_title"),
        hint: t("rules_hint"),
        empty: t("rules_empty"),
        emptyHint: t(sets.length > 0 ? "rules_empty_hint" : "rules_need_set"),
        deleteMessage: (name) => t("rule_delete_message", { name }),
      }}
      icon={<Campaign />}
      addDisabled={sets.length === 0}
      fallbackName={setName}
      details={(rule) => t("rule_details", { set: setName(rule) })}
      warning={(rule) => (setOf(rule)?.jingles.some((jingle) => jingle.enabled) === false ? t("rule_silent") : null)}
      renderDialog={(rule, onClose) => (
        <JingleRuleDialog stationId={stationId} playlists={playlists} sets={sets} rule={rule} onClose={onClose} />
      )}
    />
  );
}
