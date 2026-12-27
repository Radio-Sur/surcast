import Check from "@mui/icons-material/Check";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Divider from "@mui/material/Divider";
import ListItemIcon from "@mui/material/ListItemIcon";
import ListItemText from "@mui/material/ListItemText";
import Menu from "@mui/material/Menu";
import MenuItem from "@mui/material/MenuItem";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";

const LANGUAGES = [
  { code: "en", label: "English", flag: "🇬🇧" },
  { code: "pl", label: "Polski", flag: "🇵🇱" },
];

export function LanguageMenu() {
  const { t, i18n } = useTranslation("nav");
  const [anchorEl, setAnchorEl] = useState<HTMLElement | null>(null);

  const handleChange = (code: string) => {
    i18n.changeLanguage(code);
    setAnchorEl(null);
  };

  return (
    <>
      <Tooltip title={t("language")}>
        <Button
          onClick={(e) => setAnchorEl(e.currentTarget)}
          size="small"
          variant="outlined"
          sx={{
            borderRadius: { xs: "50%", sm: 20 },
            width: { xs: 38, sm: "auto" },
            height: { xs: 38, sm: "auto" },
            p: { xs: 0, sm: "8px 12px" },
            minWidth: { xs: 38, sm: 0 },
            flexShrink: 0,
            borderColor: "divider",
            textTransform: "none",
            color: "text.primary",
            gap: { xs: 0.25, sm: 1 },
            fontSize: "0.8rem",
            fontWeight: 600,
          }}
        >
          {LANGUAGES.find((l) => l.code === i18n.language)?.flag}
          <Box sx={{ ml: 0.5, display: { xs: "none", sm: "block" } }}>{i18n.language.toUpperCase()}</Box>
        </Button>
      </Tooltip>
      <Menu
        anchorEl={anchorEl}
        open={!!anchorEl}
        onClose={() => setAnchorEl(null)}
        slotProps={{ paper: { sx: { borderRadius: 2, mt: 1, px: 1, minWidth: 180 } } }}
      >
        <Box sx={{ px: 2, py: 1 }}>
          <Typography
            variant="caption"
            color="text.secondary"
            sx={{ fontWeight: 600, letterSpacing: "0.05em", textTransform: "uppercase" }}
          >
            {t("language")}
          </Typography>
        </Box>
        <Divider />
        <Box sx={{ py: 0.5 }}>
          {LANGUAGES.map((lang) => (
            <MenuItem
              key={lang.code}
              onClick={() => handleChange(lang.code)}
              disableRipple
              sx={{ borderRadius: 2, px: 2, py: 1, my: 0.25 }}
            >
              <ListItemIcon sx={{ minWidth: 36, fontSize: "1.1rem" }}>{lang.flag}</ListItemIcon>
              <ListItemText>{lang.label}</ListItemText>
              {i18n.language === lang.code && <Check fontSize="small" color="primary" />}
            </MenuItem>
          ))}
        </Box>
      </Menu>
    </>
  );
}
