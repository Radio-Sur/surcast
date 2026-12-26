import Box from "@mui/material/Box";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/page-header";
import { AccountsTab } from "./accounts-tab";
import { RolesTab } from "./roles-tab";

const TABS = ["accounts", "roles"] as const;
type TabName = (typeof TABS)[number];

export function UsersPage() {
  const { t } = useTranslation("users");
  const [tab, setTab] = useState<TabName>("accounts");

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader title={t("title")} subtitle={t("subtitle")} />
      <Tabs
        value={tab}
        onChange={(_, value: TabName) => setTab(value)}
        sx={{ borderBottom: 1, borderColor: "divider", minWidth: 0 }}
      >
        {TABS.map((name) => (
          <Tab key={name} value={name} id={`users-tab-${name}`} aria-controls="users-panel" label={t(`tab_${name}`)} />
        ))}
      </Tabs>
      <div role="tabpanel" id="users-panel" aria-labelledby={`users-tab-${tab}`}>
        {tab === "accounts" ? <AccountsTab /> : <RolesTab />}
      </div>
    </Box>
  );
}
