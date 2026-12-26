import Box from "@mui/material/Box";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router-dom";
import { PageHeader } from "@/components/page-header";
import { ActivityTab } from "./activity-tab";
import { LogView } from "./log-view";

const TABS = ["program", "icecast", "activity"] as const;
type TabName = (typeof TABS)[number];

export function AdminLogsPage() {
  const { t } = useTranslation("logs");
  const [params, setParams] = useSearchParams();
  const tab = TABS.find((name) => name === params.get("tab")) ?? "program";

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader title={t("title")} subtitle={t("subtitle")} />
      <Tabs
        value={tab}
        // The filters of one tab mean nothing in another.
        onChange={(_, value: TabName) => setParams(value === "program" ? {} : { tab: value }, { replace: true })}
        variant="scrollable"
        sx={{ borderBottom: 1, borderColor: "divider", minWidth: 0 }}
      >
        {TABS.map((name) => (
          <Tab key={name} value={name} id={`logs-tab-${name}`} aria-controls="logs-panel" label={t(`tab_${name}`)} />
        ))}
      </Tabs>
      <div role="tabpanel" id="logs-panel" aria-labelledby={`logs-tab-${tab}`}>
        {tab === "activity" ? <ActivityTab /> : <LogView key={tab} kind={tab} />}
      </div>
    </Box>
  );
}
