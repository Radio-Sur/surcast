import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { CheckOption } from "./check-option";

/** Longer lists get a filter. */
const FILTER_ABOVE = 15;

export interface CheckListItem<K> {
  key: K;
  label: string;
  hint: string;
  chips?: string[];
  /** Cannot be chosen. */
  locked?: boolean;
}

export function CheckList<K extends string | number>({
  title,
  help,
  items,
  chosen,
  disabled,
  onChange,
}: {
  title: string;
  help?: string;
  items: CheckListItem<K>[];
  chosen: ReadonlySet<K>;
  disabled: boolean;
  onChange: (chosen: ReadonlySet<K>) => void;
}) {
  const { t } = useTranslation("azuracast-selection");
  const titleId = useId();
  const [filter, setFilter] = useState("");
  const needle = filter.trim().toLocaleLowerCase();
  const shown = needle ? items.filter(({ label }) => label.toLocaleLowerCase().includes(needle)) : items;

  const set = (changed: CheckListItem<K>[], checked: boolean) => {
    const next = new Set(chosen);
    for (const { key, locked } of changed) {
      if (checked && !locked) next.add(key);
      else next.delete(key);
    }
    onChange(next);
  };

  return (
    <Box role="group" aria-labelledby={titleId}>
      <Box sx={{ display: "flex", flexWrap: "wrap", alignItems: "center", columnGap: 1 }}>
        <Typography id={titleId} variant="subtitle2" color="text.secondary">
          {title}
        </Typography>
        <Typography variant="body2" color="text.secondary" sx={{ mr: "auto" }}>
          {t("chosen_of", { chosen: chosen.size, total: items.filter(({ locked }) => !locked).length })}
        </Typography>
        <Button size="small" disabled={disabled} onClick={() => set(shown, true)}>
          {t(needle ? "select_found" : "select_all")}
        </Button>
        <Button size="small" disabled={disabled} onClick={() => set(shown, false)}>
          {t(needle ? "select_none_found" : "select_none")}
        </Button>
      </Box>
      {help && (
        <Typography variant="body2" color="text.secondary">
          {help}
        </Typography>
      )}
      {items.length > FILTER_ABOVE && (
        <TextField
          size="small"
          fullWidth
          type="search"
          label={t("filter")}
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          sx={{ my: 1 }}
        />
      )}
      <Box
        sx={{
          display: "grid",
          gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "repeat(2, minmax(0, 1fr))" },
          columnGap: 2,
          maxHeight: 360,
          overflowY: "auto",
          // Room for the checkboxes, which reach out to the left of their label.
          pl: 1.5,
        }}
      >
        {shown.map((item) => (
          <CheckOption
            key={item.key}
            label={item.label}
            hint={item.hint}
            chips={item.chips}
            checked={chosen.has(item.key)}
            disabled={disabled || item.locked}
            onChange={(checked) => set([item], checked)}
          />
        ))}
      </Box>
      {shown.length === 0 && (
        <Typography variant="body2" color="text.secondary">
          {t("filter_empty")}
        </Typography>
      )}
    </Box>
  );
}
