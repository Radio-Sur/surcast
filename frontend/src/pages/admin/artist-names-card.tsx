import Save from "@mui/icons-material/Save";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import Divider from "@mui/material/Divider";
import Skeleton from "@mui/material/Skeleton";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArtistListEditor } from "@/components/artists/artist-list-editor";
import { useArtistNames, useSaveArtistNames } from "@/hooks/use-artist-names";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { useArtistSplit } from "@/hooks/use-songs";
import { withArtist } from "@/lib/artists";
import { reportHttpError } from "@/lib/report-error";
import { LoadError } from "@/pages/admin/tts/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";

/** Shows how the server splits a credit, with the names that are saved. */
function TryOut({ unsaved }: { unsaved: boolean }) {
  const { t } = useTranslation("artists");
  const [text, setText] = useState("");
  const credit = text.trim();
  const settled = useDebouncedValue(credit, 300);
  const { data, isError } = useArtistSplit(settled, { enabled: true });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
      <Typography variant="subtitle2" component="h3">
        {t("try_title")}
      </Typography>
      <TextField
        fullWidth
        size="small"
        label={t("try_label")}
        value={text}
        onChange={(e) => setText(e.target.value)}
        helperText={[t("try_hint"), unsaved && t("try_unsaved")].filter(Boolean).join(" ")}
      />
      <Box role="status">
        {credit !== "" && isError && settled === credit && (
          <Typography variant="body2" color="error">
            {t("try_failed")}
          </Typography>
        )}
        {credit !== "" && data && (
          <Box
            component="ul"
            aria-label={t("try_result")}
            sx={{ listStyle: "none", m: 0, p: 0, display: "flex", flexWrap: "wrap", gap: 1 }}
          >
            {data.map((name) => (
              <Box component="li" key={name} sx={{ maxWidth: "100%" }}>
                <Chip label={name} />
              </Box>
            ))}
          </Box>
        )}
      </Box>
    </Box>
  );
}

function NamesForm({ saved }: { saved: string[] }) {
  const { t } = useTranslation(["artists", "common"]);
  const { showError, showSnackbar } = useSnackbar();
  const save = useSaveArtistNames();
  const [names, setNames] = useState(saved);
  const [adding, setAdding] = useState("");

  // A name that is still in the field counts, too.
  const next = withArtist(names, adding);
  const dirty = next.length !== saved.length || next.some((name, index) => name !== saved[index]);

  const handleSave = () => {
    setNames(next);
    setAdding("");
    save.mutate(next, {
      onSuccess: (answer) => {
        setNames(answer.names);
        showSnackbar(t("names_saved", { count: answer.changed_songs }), "success");
      },
      onError: (error) => reportHttpError(showError, error, "Failed to save artist names"),
    });
  };

  return (
    <>
      <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
        {names.length === 0 && (
          <Typography variant="body2" color="text.secondary">
            {t("names_empty")}
          </Typography>
        )}
        <ArtistListEditor
          names={names}
          label={t("names_list")}
          addLabel={t("names_add")}
          // The answer replaces the names, and with them any change made meanwhile.
          busy={save.isPending}
          adding={adding}
          onAddingChange={setAdding}
          onChange={setNames}
        />
        <Typography variant="caption" color="text.secondary">
          {t("names_manual_hint")}
        </Typography>
        <Box>
          <Button variant="contained" startIcon={<Save />} onClick={handleSave} disabled={!dirty || save.isPending}>
            {t(save.isPending ? "common:saving" : "names_save")}
          </Button>
        </Box>
      </Box>
      <Divider />
      <TryOut unsaved={dirty} />
    </>
  );
}

/** For administrators: names that look like several artists. */
export function ArtistNamesCard() {
  const { t } = useTranslation("artists");
  const titleId = useId();
  const { data, error, refetch } = useArtistNames();

  return (
    <Card
      component="section"
      aria-labelledby={titleId}
      variant="outlined"
      sx={{ borderRadius: 3, maxWidth: 900, width: "100%" }}
    >
      <CardContent
        sx={{
          p: { xs: 2, sm: 4 },
          "&:last-child": { pb: { xs: 2, sm: 4 } },
          display: "flex",
          flexDirection: "column",
          gap: 3,
        }}
      >
        <Box>
          <Typography id={titleId} variant="subtitle1" component="h2" sx={{ fontWeight: 600 }}>
            {t("names_title")}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {t("names_help")}
          </Typography>
        </Box>
        {data ? (
          <NamesForm saved={data.names} />
        ) : error ? (
          <LoadError error={error} onRetry={refetch} />
        ) : (
          <Skeleton variant="rounded" height={160} />
        )}
      </CardContent>
    </Card>
  );
}
