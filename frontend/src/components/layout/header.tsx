import Check from "@mui/icons-material/Check";
import MenuIcon from "@mui/icons-material/Menu";
import Avatar from "@mui/material/Avatar";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Divider from "@mui/material/Divider";
import IconButton from "@mui/material/IconButton";
import ListItemIcon from "@mui/material/ListItemIcon";
import ListItemText from "@mui/material/ListItemText";
import Menu from "@mui/material/Menu";
import MenuItem from "@mui/material/MenuItem";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate } from "react-router-dom";
import { ThemeToggle } from "@/components/theme-toggle";
import { useAuth } from "@/hooks/use-auth";
import { usePermissions } from "@/hooks/use-permissions";
import { ACCOUNT_PAGE } from "./pages";

const LANGUAGES = [
  { code: "en", label: "English", flag: "🇬🇧" },
  { code: "pl", label: "Polski", flag: "🇵🇱" },
];

export function Header({ onMenuClick }: { onMenuClick?: () => void }) {
  const { t, i18n } = useTranslation("nav");
  const { user, logout } = useAuth();
  const access = usePermissions();
  const navigate = useNavigate();
  const [anchorEl, setAnchorEl] = useState<HTMLElement | null>(null);
  const [langAnchorEl, setLangAnchorEl] = useState<HTMLElement | null>(null);

  const name = user?.display_name || user?.username;
  const initials = name?.slice(0, 2).toUpperCase() ?? "U";

  const handleLangChange = (code: string) => {
    i18n.changeLanguage(code);
    setLangAnchorEl(null);
  };

  const handleLogout = () => {
    setAnchorEl(null);
    logout();
    navigate("/login");
  };

  return (
    <Box
      component="header"
      sx={{
        px: { xs: 2, sm: 3, md: 4 },
        py: { xs: 1.25, sm: 2 },
        display: "flex",
        alignItems: "center",
        gap: { xs: 0.5, sm: 1 },
        position: "sticky",
        top: 0,
        zIndex: (theme) => theme.zIndex.appBar,
        backdropFilter: "blur(12px)",
        bgcolor: "background.default",
      }}
    >
      {onMenuClick && (
        <IconButton
          aria-label={t("open_menu")}
          onClick={onMenuClick}
          size="small"
          sx={{ display: { xs: "inline-flex", md: "none" }, mr: 0.5 }}
        >
          <MenuIcon />
        </IconButton>
      )}
      <Box sx={{ flex: 1 }} />
      <Tooltip title={t("language")}>
        <Button
          onClick={(e) => setLangAnchorEl(e.currentTarget)}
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
        anchorEl={langAnchorEl}
        open={!!langAnchorEl}
        onClose={() => setLangAnchorEl(null)}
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
              onClick={() => handleLangChange(lang.code)}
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
      <ThemeToggle />
      <IconButton
        onClick={(e) => setAnchorEl(e.currentTarget)}
        size="small"
        aria-label={name}
        sx={{
          borderRadius: { xs: "50%", sm: 3 },
          width: { xs: 38, sm: "auto" },
          height: { xs: 38, sm: "auto" },
          minWidth: { xs: 38, sm: "auto" },
          minHeight: { xs: 38, sm: "auto" },
          px: { xs: 0, sm: 1.5 },
          py: { xs: 0, sm: 0.5 },
          flexShrink: 0,
          gap: 1,
          "&:hover": { bgcolor: "action.hover" },
        }}
      >
        <Typography variant="body2" sx={{ fontWeight: 600, display: { xs: "none", sm: "block" } }}>
          {name}
        </Typography>
        <Avatar
          sx={{
            width: { xs: 38, sm: 30 },
            height: { xs: 38, sm: 30 },
            fontSize: { xs: 14, sm: 12 },
            fontWeight: 700,
            bgcolor: "primary.main",
            color: "primary.contrastText",
          }}
        >
          {initials}
        </Avatar>
      </IconButton>
      <Menu
        anchorEl={anchorEl}
        open={!!anchorEl}
        onClose={() => setAnchorEl(null)}
        slotProps={{
          paper: {
            sx: { borderRadius: 2, mt: 1, minWidth: 240, px: 2 },
          },
        }}
      >
        <Box sx={{ px: 2, py: 1.5 }}>
          {user?.display_name && <Typography variant="body2">{user.display_name}</Typography>}
          <Typography variant="body2" sx={{ fontWeight: 700 }}>
            @{user?.username}
          </Typography>
        </Box>
        <Divider />
        {ACCOUNT_PAGE.allowed(access) && (
          <MenuItem
            component={Link}
            to={ACCOUNT_PAGE.path}
            onClick={() => setAnchorEl(null)}
            sx={{ borderRadius: 2, my: 0.5, px: 2, py: 1 }}
          >
            {t("account")}
          </MenuItem>
        )}
        <MenuItem onClick={handleLogout} sx={{ borderRadius: 2, my: 0.5, px: 2, py: 1 }}>
          {t("log_out")}
        </MenuItem>
      </Menu>
    </Box>
  );
}
