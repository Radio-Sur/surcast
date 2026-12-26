import ExpandMore from "@mui/icons-material/ExpandMore";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import List from "@mui/material/List";
import ListItemButton from "@mui/material/ListItemButton";
import ListItemText from "@mui/material/ListItemText";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { exampleScript, TAG_GROUPS, tagInsertion, tagLabel } from "@/lib/tts-template-tags";
import type { TtsTemplateKind } from "@/types/tts";
import { MonoBlock } from "./mono-block";

function PythonHelp({ onInsert }: { onInsert: (text: string) => void }) {
  const { t } = useTranslation("tts");
  const script = exampleScript({
    songComment: t("example_comment_song"),
    fetchComment: t("example_comment_fetch"),
    printComment: t("example_comment_print"),
    sayHeadline: t("example_say_headline"),
    sayNext: t("example_say_next"),
  });
  return (
    <>
      <Alert severity="warning">{t("python_server_notice")}</Alert>
      <Alert severity="info">{t("python_live_notice")}</Alert>
      <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 1 }}>
        <Typography variant="subtitle2">{t("python_example")}</Typography>
        <Button size="small" onClick={() => onInsert(script)}>
          {t("python_example_insert")}
        </Button>
      </Box>
      <MonoBlock>{script}</MonoBlock>
    </>
  );
}

export function TagPanel({ kind, onInsert }: { kind: TtsTemplateKind; onInsert: (text: string) => void }) {
  const { t } = useTranslation("tts");
  const isPython = kind === "python";
  const liveBadge = <Chip size="small" color="warning" variant="outlined" label={t("live_badge")} />;

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      {isPython && <PythonHelp onInsert={onInsert} />}
      <Box>
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {t(isPython ? "tags_python_title" : "tags_title")}
        </Typography>
        <Typography variant="body2" color="text.secondary">
          {t(isPython ? "tags_python_help" : "tags_help")}
        </Typography>
      </Box>
      {!isPython && (
        <Box sx={{ display: "flex", alignItems: "flex-start", gap: 1 }}>
          {liveBadge}
          <Typography variant="caption" color="text.secondary">
            {t("live_help")}
          </Typography>
        </Box>
      )}
      <Box>
        {TAG_GROUPS.filter((group) => !isPython || !group.handlebarsOnly).map((group) => (
          <Accordion
            key={group.id}
            variant="outlined"
            disableGutters
            defaultExpanded={group.id === "next"}
            slotProps={{ transition: { unmountOnExit: true } }}
          >
            <AccordionSummary expandIcon={<ExpandMore />}>
              <Typography variant="body2" sx={{ fontWeight: 600 }}>
                {t(group.title)}
              </Typography>
            </AccordionSummary>
            <AccordionDetails sx={{ p: 0 }}>
              <List dense disablePadding>
                {group.tags.map((tag) => (
                  <ListItemButton key={tag.path} onClick={() => onInsert(tagInsertion(kind, tag))} sx={{ gap: 1 }}>
                    <ListItemText
                      primary={tagLabel(kind, tag)}
                      secondary={t(tag.description)}
                      slotProps={{
                        primary: { sx: { fontFamily: "monospace", fontSize: 13, overflowWrap: "anywhere" } },
                      }}
                    />
                    {tag.live && !isPython && liveBadge}
                  </ListItemButton>
                ))}
              </List>
            </AccordionDetails>
          </Accordion>
        ))}
      </Box>
    </Box>
  );
}
