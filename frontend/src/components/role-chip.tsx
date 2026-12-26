import Chip from "@mui/material/Chip";
import { useTranslation } from "react-i18next";
import type { AccountType } from "@/types/accounts";

const COLORS = { admin: "error", user: "primary", demo: "warning" } as const;

export function RoleChip({ role }: { role: AccountType }) {
  const { t } = useTranslation("users");
  return <Chip label={t(`role_${role}`)} color={COLORS[role]} size="small" variant="outlined" />;
}
