import Code from "@mui/icons-material/Code";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Subject from "@mui/icons-material/Subject";
import Box from "@mui/material/Box";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import { type ReactNode, useState } from "react";
import { useTranslation } from "react-i18next";
import { Navigate } from "react-router-dom";
import { PageHeader } from "@/components/page-header";
import { useAuth } from "@/hooks/use-auth";
import { ProvidersTab } from "./providers-tab";
import { PythonTab } from "./python-tab";
import { TemplatesTab } from "./templates-tab";

const TABS = ["templates", "providers", "python"] as const;
type TabName = (typeof TABS)[number];

const TAB_ICONS = { templates: <Subject />, providers: <RecordVoiceOver />, python: <Code /> };

export function AdminTtsPage() {
  const { t } = useTranslation("tts");
  const { user } = useAuth();
  const [tab, setTab] = useState<TabName>("templates");

  if (!user) return null;
  if (user.role !== "admin") return <Navigate to="/" replace />;

  // Panels stay mounted so unsaved provider changes survive a look at another tab.
  const panel = (name: TabName, content: ReactNode) => (
    <div role="tabpanel" id={`tts-panel-${name}`} aria-labelledby={`tts-tab-${name}`} hidden={tab !== name}>
      {content}
    </div>
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader title={t("title")} subtitle={t("subtitle")} />
      <Tabs
        value={tab}
        onChange={(_, value: TabName) => setTab(value)}
        variant="scrollable"
        scrollButtons="auto"
        allowScrollButtonsMobile
        sx={{ borderBottom: 1, borderColor: "divider", minWidth: 0 }}
      >
        {TABS.map((name) => (
          <Tab
            key={name}
            value={name}
            id={`tts-tab-${name}`}
            aria-controls={`tts-panel-${name}`}
            icon={TAB_ICONS[name]}
            iconPosition="start"
            label={t(`tab_${name}`)}
          />
        ))}
      </Tabs>
      {panel("templates", <TemplatesTab onOpenPython={() => setTab("python")} />)}
      {panel("providers", <ProvidersTab />)}
      {panel("python", <PythonTab />)}
    </Box>
  );
}
