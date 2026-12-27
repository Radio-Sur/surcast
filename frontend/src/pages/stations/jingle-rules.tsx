import Campaign from "@mui/icons-material/Campaign";
import { useTranslation } from "react-i18next";
import { useDeleteJingleRule, useJingleRules, useSaveJingleRule } from "@/hooks/use-jingles";
import { validityState } from "@/lib/validity";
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
  /** Why its set gives it nothing to play today. */
  const silence = (rule: JingleRule) => {
    const enabled = setOf(rule)?.jingles.filter((jingle) => jingle.enabled);
    if (!enabled) return null;
    if (enabled.length === 0) return t("rule_silent");
    return enabled.some((jingle) => validityState(jingle) === "valid") ? null : t("rule_silent_dates");
  };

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
      warning={silence}
      renderDialog={(rule, onClose) => (
        <JingleRuleDialog stationId={stationId} playlists={playlists} sets={sets} rule={rule} onClose={onClose} />
      )}
    />
  );
}
