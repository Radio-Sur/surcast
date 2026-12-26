import Alert from "@mui/material/Alert";
import MenuItem from "@mui/material/MenuItem";
import Skeleton from "@mui/material/Skeleton";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useJingleSets } from "@/hooks/use-jingles";
import { serverMessage } from "@/lib/is-http-error";
import type { JingleSet } from "@/types/jingles";

/** A certain jingle, or whichever the set gives next. */
export type JingleChoice = { jingle_id: string } | { set_id: string };

const NEXT = "next";
const hasEnabled = (set: JingleSet) => set.jingles.some((jingle) => jingle.enabled);

export function JingleSelect({
  stationId,
  onChange,
}: {
  stationId: string;
  onChange: (choice: JingleChoice | null) => void;
}) {
  const { t } = useTranslation("jingles");
  const { data, error } = useJingleSets(stationId);
  const [setId, setSetId] = useState("");
  const [jingleId, setJingleId] = useState("");

  if (!data) {
    return error ? <Alert severity="error">{serverMessage(error)}</Alert> : <Skeleton variant="rounded" height={40} />;
  }
  const sets = data.filter((set) => set.jingles.length > 0);
  if (sets.length === 0) return <Alert severity="info">{t("insert_empty")}</Alert>;
  const set = sets.find(({ id }) => id === setId);

  const chooseSet = (id: string) => {
    const next = sets.find((candidate) => candidate.id === id);
    const automatic = !!next && hasEnabled(next);
    setSetId(id);
    setJingleId(automatic ? NEXT : "");
    onChange(automatic ? { set_id: id } : null);
  };

  return (
    <>
      <TextField
        select
        required
        fullWidth
        size="small"
        label={t("set")}
        value={setId}
        onChange={(e) => chooseSet(e.target.value)}
      >
        {sets.map(({ id, name }) => (
          <MenuItem key={id} value={id}>
            {name}
          </MenuItem>
        ))}
      </TextField>
      {set && (
        <TextField
          select
          required
          fullWidth
          size="small"
          label={t("jingle")}
          value={jingleId}
          onChange={(e) => {
            setJingleId(e.target.value);
            onChange(e.target.value === NEXT ? { set_id: set.id } : { jingle_id: e.target.value });
          }}
        >
          {hasEnabled(set) && <MenuItem value={NEXT}>{t("insert_next")}</MenuItem>}
          {set.jingles.map(({ id, name, enabled }) => (
            <MenuItem key={id} value={id}>
              {enabled ? name : t("insert_disabled", { name })}
            </MenuItem>
          ))}
        </TextField>
      )}
    </>
  );
}
