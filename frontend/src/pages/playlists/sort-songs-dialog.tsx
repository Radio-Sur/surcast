import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import Radio from "@mui/material/Radio";
import RadioGroup from "@mui/material/RadioGroup";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";

export function SortSongsDialog({
  open,
  isPending,
  onSort,
  onClose,
}: {
  open: boolean;
  isPending: boolean;
  onSort: (order: "asc" | "desc") => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const titleId = useId();
  const [order, setOrder] = useState<"asc" | "desc">("asc");

  return (
    <Dialog open={open} onClose={isPending ? undefined : onClose} aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t("playlists:sort_by_file_name")}</DialogTitle>
      <DialogContent>
        <DialogContentText>{t("playlists:sort_message")}</DialogContentText>
        <RadioGroup
          aria-labelledby={titleId}
          value={order}
          onChange={(e) => setOrder(e.target.value as "asc" | "desc")}
          sx={{ mt: 1 }}
        >
          <FormControlLabel value="asc" control={<Radio />} label={t("playlists:sort_ascending")} />
          <FormControlLabel value="desc" control={<Radio />} label={t("playlists:sort_descending")} />
        </RadioGroup>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose} disabled={isPending}>
          {t("common:cancel")}
        </Button>
        <Button variant="contained" onClick={() => onSort(order)} disabled={isPending}>
          {isPending ? t("playlists:sort_pending") : t("playlists:sort_confirm")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
