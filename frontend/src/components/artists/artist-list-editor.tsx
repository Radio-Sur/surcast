import ChevronLeft from "@mui/icons-material/ChevronLeft";
import ChevronRight from "@mui/icons-material/ChevronRight";
import Close from "@mui/icons-material/Close";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import ButtonBase from "@mui/material/ButtonBase";
import IconButton from "@mui/material/IconButton";
import InputBase from "@mui/material/InputBase";
import TextField from "@mui/material/TextField";
import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { withArtist, withRenamedArtist } from "@/lib/artists";

const MAX_LENGTH = 255;

type Action = "name" | "earlier" | "later" | "remove";

/** Names as chips that can be added, renamed, removed and, when `ordered`, moved, all of it by keyboard, too. */
export function ArtistListEditor({
  names,
  label,
  addLabel,
  ordered = false,
  busy = false,
  adding,
  onAddingChange,
  onChange,
}: {
  names: string[];
  label: string;
  addLabel: string;
  /** Whether the order means something. */
  ordered?: boolean;
  /** Whether the names are about to be replaced by others. Nothing can be changed until then. */
  busy?: boolean;
  /** What is typed in the field for a new name. */
  adding: string;
  onAddingChange: (name: string) => void;
  onChange: (names: string[]) => void;
}) {
  const { t } = useTranslation(["artists", "common"]);
  const [renaming, setRenaming] = useState<{ from: string; to: string } | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const list = useRef<HTMLUListElement>(null);
  const addField = useRef<HTMLInputElement>(null);
  const focusNext = useRef<{ action: Action; index: number } | null>(null);

  // The pressed button moves, is disabled or goes away with the change, which
  // would leave the keyboard without a place on the page.
  useEffect(() => {
    if (!focusNext.current) return;
    const { action, index } = focusNext.current;
    focusNext.current = null;
    const item = list.current?.children[index];
    (item?.querySelector<HTMLElement>(`[data-action="${action}"]`) ?? addField.current)?.focus();
  });

  const add = () => {
    const next = withArtist(names, adding);
    const name = adding.trim();
    onAddingChange("");
    if (name !== "") setAnnouncement(t(next === names ? "on_list" : "added", { name }));
    if (next !== names) onChange(next);
  };

  const remove = (index: number) => {
    focusNext.current = { action: "remove", index: Math.min(index, names.length - 2) };
    setAnnouncement(t("removed", { name: names[index] }));
    onChange(names.filter((_, other) => other !== index));
  };

  const move = (from: number, to: number) => {
    const next = [...names];
    const [name] = next.splice(from, 1);
    next.splice(to, 0, name);
    let action: Action = to < from ? "earlier" : "later";
    if (to === 0) action = "later";
    else if (to === names.length - 1) action = "earlier";
    focusNext.current = { action, index: to };
    setAnnouncement(t("moved", { name, position: to + 1, total: names.length }));
    onChange(next);
  };

  const finishRename = (keepFocus: boolean) => {
    if (!renaming) return;
    const { from, to } = renaming;
    const next = withRenamedArtist(names, from, to);
    const renamed = next !== names;
    if (keepFocus) focusNext.current = { action: "name", index: next.indexOf(renamed ? to.trim() : from) };
    setRenaming(null);
    if (!renamed) return;
    setAnnouncement(t("renamed", { from, to: to.trim() }));
    onChange(next);
  };

  const handleRenameKey = (event: KeyboardEvent) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Enter") {
      event.preventDefault();
      finishRename(true);
    } else if (event.key === "Escape") {
      // It ends the renaming, not the dialog around it.
      event.stopPropagation();
      if (renaming) focusNext.current = { action: "name", index: names.indexOf(renaming.from) };
      setRenaming(null);
    }
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
      <Box
        ref={list}
        component="ul"
        aria-label={label}
        aria-busy={busy}
        sx={{
          listStyle: "none",
          m: 0,
          p: 0,
          display: names.length > 0 ? "flex" : "none",
          flexWrap: "wrap",
          gap: 1,
          opacity: busy ? 0.6 : 1,
        }}
      >
        {names.map((name, index) => (
          <Box
            component="li"
            key={name}
            sx={{
              display: "inline-flex",
              alignItems: "center",
              minWidth: 0,
              maxWidth: "100%",
              minHeight: 34,
              px: 0.5,
              border: 1,
              borderColor: ordered && index === 0 ? "primary.main" : "divider",
              borderRadius: "17px",
            }}
          >
            {renaming?.from === name ? (
              <InputBase
                autoFocus
                value={renaming.to}
                onChange={(e) => setRenaming({ from: name, to: e.target.value })}
                onKeyDown={handleRenameKey}
                onBlur={() => finishRename(false)}
                inputProps={{ "aria-label": t("new_name", { name }), maxLength: MAX_LENGTH }}
                sx={{ px: 1, typography: "body2", width: `${Math.max(renaming.to.length, 8) + 4}ch`, maxWidth: "100%" }}
              />
            ) : (
              <>
                {ordered && names.length > 1 && (
                  <IconButton
                    data-action="earlier"
                    size="small"
                    aria-label={t("move_earlier", { name })}
                    disabled={busy || index === 0}
                    onClick={() => move(index, index - 1)}
                    sx={{ p: 0.375 }}
                  >
                    <ChevronLeft fontSize="small" />
                  </IconButton>
                )}
                <ButtonBase
                  data-action="name"
                  aria-label={t("rename", { name })}
                  title={t("rename", { name })}
                  disabled={busy}
                  onClick={() => setRenaming({ from: name, to: name })}
                  sx={{
                    px: 0.75,
                    py: 0.375,
                    minWidth: 0,
                    borderRadius: 1,
                    typography: "body2",
                    textAlign: "left",
                    overflowWrap: "anywhere",
                    "&:hover, &.Mui-focusVisible": { bgcolor: "action.hover" },
                  }}
                >
                  {name}
                </ButtonBase>
                {ordered && names.length > 1 && (
                  <IconButton
                    data-action="later"
                    size="small"
                    aria-label={t("move_later", { name })}
                    disabled={busy || index === names.length - 1}
                    onClick={() => move(index, index + 1)}
                    sx={{ p: 0.375 }}
                  >
                    <ChevronRight fontSize="small" />
                  </IconButton>
                )}
                <IconButton
                  data-action="remove"
                  size="small"
                  aria-label={t("remove", { name })}
                  disabled={busy}
                  onClick={() => remove(index)}
                  sx={{ p: 0.375 }}
                >
                  <Close fontSize="small" />
                </IconButton>
              </>
            )}
          </Box>
        ))}
      </Box>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
        <TextField
          fullWidth
          size="small"
          label={addLabel}
          value={adding}
          disabled={busy}
          onChange={(e) => onAddingChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== "Enter" || e.nativeEvent.isComposing) return;
            e.preventDefault();
            add();
          }}
          inputRef={addField}
          slotProps={{ htmlInput: { maxLength: MAX_LENGTH } }}
        />
        <Button onClick={add} disabled={busy || adding.trim() === ""}>
          {t("common:add")}
        </Button>
      </Box>
      <Box
        role="status"
        sx={{ position: "absolute", width: "1px", height: "1px", overflow: "hidden", clipPath: "inset(50%)" }}
      >
        {announcement}
      </Box>
    </Box>
  );
}
