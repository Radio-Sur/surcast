import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import Drawer from "@mui/material/Drawer";
import List from "@mui/material/List";
import ListItemButton from "@mui/material/ListItemButton";
import ListItemIcon from "@mui/material/ListItemIcon";
import ListItemText from "@mui/material/ListItemText";
import { useTheme } from "@mui/material/styles";
import Typography from "@mui/material/Typography";
import useMediaQuery from "@mui/material/useMediaQuery";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router-dom";
import { usePermissions } from "@/hooks/use-permissions";
import { ADMIN_NAV, isWithin, MAIN_NAV, type NavItem } from "./pages";

const DRAWER_WIDTH = 260;

export function Sidebar({ mobileOpen = false, onClose }: { mobileOpen?: boolean; onClose?: () => void }) {
  const { t } = useTranslation("nav");
  const theme = useTheme();
  const isMobile = useMediaQuery(theme.breakpoints.down("md"));
  const navigate = useNavigate();
  const location = useLocation();
  const access = usePermissions();
  const { isDemo } = access;
  const adminItems = ADMIN_NAV.filter((item) => item.allowed(access));

  const renderItem = (item: NavItem) => {
    const active = isWithin(item, location.pathname);
    const Icon = item.icon;
    return (
      <ListItemButton
        key={item.path}
        onClick={() => {
          navigate(item.path);
          onClose?.();
        }}
        selected={active}
        aria-current={active ? "page" : undefined}
        sx={{
          borderRadius: 3,
          mb: 0.5,
          py: 1.25,
          "&:hover": {
            bgcolor: "action.hover",
          },
        }}
      >
        <ListItemIcon sx={{ minWidth: 40 }}>
          <Icon fontSize="small" />
        </ListItemIcon>
        <ListItemText primary={t(item.label)} slotProps={{ primary: { sx: { fontSize: 14, fontWeight: 500 } } }} />
      </ListItemButton>
    );
  };

  const content = (
    <>
      <Box sx={{ p: isDemo ? 2 : 3.5, display: "flex", alignItems: "center", gap: isDemo ? 1 : 1.5 }}>
        <Box
          component="img"
          src="/sur_logo.png"
          alt={t("brand_full")}
          sx={{ width: isDemo ? 36 : 52, height: isDemo ? 36 : 52, borderRadius: 1.5, flexShrink: 0 }}
        />
        <Typography
          variant="h4"
          sx={{
            fontWeight: 800,
            letterSpacing: "-0.03em",
            lineHeight: 1.2,
            fontSize: { xs: 26, md: isDemo ? 26 : undefined },
          }}
        >
          <Box component="span" sx={{ color: "primary.main" }}>
            {t("brand_sur")}
          </Box>
          {t("brand_cast")}
        </Typography>
        {isDemo && <Chip label="DEMO" size="small" color="warning" variant="outlined" />}
      </Box>

      <List sx={{ px: 1.5, mt: 1 }}>
        {MAIN_NAV.filter((item) => item.allowed(access)).map(renderItem)}
        {adminItems.length > 0 && (
          <Typography
            variant="caption"
            sx={{
              px: 1,
              pt: 2,
              pb: 0.5,
              display: "block",
              color: "text.disabled",
              fontWeight: 600,
              letterSpacing: 0.5,
            }}
          >
            {t("admin")}
          </Typography>
        )}
        {adminItems.map(renderItem)}
      </List>
    </>
  );

  if (isMobile) {
    return (
      <Drawer
        variant="temporary"
        open={mobileOpen}
        onClose={onClose}
        ModalProps={{ keepMounted: true }}
        sx={{
          "& .MuiDrawer-paper": {
            width: DRAWER_WIDTH,
            maxWidth: "85vw",
            boxSizing: "border-box",
            borderRight: 1,
            borderColor: "divider",
            pb: "env(safe-area-inset-bottom)",
          },
        }}
      >
        {content}
      </Drawer>
    );
  }

  return (
    <Drawer
      variant="permanent"
      sx={{
        width: DRAWER_WIDTH,
        flexShrink: 0,
        "& .MuiDrawer-paper": {
          width: DRAWER_WIDTH,
          boxSizing: "border-box",
          borderRight: 1,
          borderColor: "divider",
        },
      }}
    >
      {content}
    </Drawer>
  );
}
