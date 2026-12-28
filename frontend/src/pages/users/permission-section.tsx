import ExpandMore from "@mui/icons-material/ExpandMore";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormGroup from "@mui/material/FormGroup";
import Typography from "@mui/material/Typography";
import { type ReactNode, useId } from "react";
import { useTranslation } from "react-i18next";
import { withIncluded } from "@/lib/permissions";
import type { Permission } from "@/types/accounts";

export interface PermissionGroup<P extends Permission> {
  name: "library" | "system" | "on_air" | "live" | "management" | "playlist";
  permissions: readonly P[];
}

/**
 * A collapsible matrix of permissions. A permission that another selected one
 * includes, or that `inherited` grants anyway, is checked and locked.
 */
export function PermissionSection<P extends Permission>({
  title,
  help,
  groups,
  selected,
  inherited = [],
  defaultExpanded,
  onChange,
  children,
}: {
  title: string;
  help?: string;
  groups: readonly PermissionGroup<P>[];
  selected: readonly P[];
  inherited?: readonly P[];
  defaultExpanded?: boolean;
  onChange: (selected: P[]) => void;
  children?: ReactNode;
}) {
  const { t } = useTranslation("users");
  const id = useId();
  const all = groups.flatMap((group) => group.permissions);
  const effective = withIncluded(all, [...selected, ...inherited]);

  const toggle = (permission: P) =>
    onChange(
      selected.includes(permission) ? selected.filter((other) => other !== permission) : [...selected, permission],
    );

  const isLocked = (permission: P) => {
    const others = selected.filter((other) => other !== permission);
    return withIncluded(all, [...others, ...inherited]).includes(permission);
  };

  return (
    <Accordion
      variant="outlined"
      disableGutters
      defaultExpanded={defaultExpanded}
      slotProps={{ transition: { unmountOnExit: true } }}
      sx={{ borderRadius: 3, "&::before": { display: "none" } }}
    >
      <AccordionSummary expandIcon={<ExpandMore />} id={`${id}-title`} aria-controls={`${id}-content`}>
        <Box sx={{ display: "flex", flexWrap: "wrap", alignItems: "baseline", columnGap: 1.5, minWidth: 0 }}>
          <Typography component="span" sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>
            {title}
          </Typography>
          <Typography component="span" variant="body2" color="text.secondary">
            {t("permission_count", { count: effective.length })}
          </Typography>
        </Box>
      </AccordionSummary>
      <AccordionDetails sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        {help && (
          <Typography variant="body2" color="text.secondary">
            {help}
          </Typography>
        )}
        {groups.map((group) => (
          <Box key={group.name}>
            <Typography variant="subtitle2" color="text.secondary">
              {t(`permission_groups.${group.name}`)}
            </Typography>
            <FormGroup sx={{ display: "grid", gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr" }, columnGap: 2 }}>
              {group.permissions.map((permission) => (
                <FormControlLabel
                  key={permission}
                  sx={{ alignItems: "flex-start", mr: 0 }}
                  disabled={isLocked(permission)}
                  control={
                    <Checkbox
                      checked={effective.includes(permission)}
                      onChange={() => toggle(permission)}
                      slotProps={{
                        input: {
                          "aria-label": t(`permissions.${permission}.label`),
                          "aria-describedby": `${id}-${permission}`,
                        },
                      }}
                    />
                  }
                  label={
                    <Box sx={{ py: 1 }}>
                      {t(`permissions.${permission}.label`)}
                      <Typography id={`${id}-${permission}`} variant="body2" color="text.secondary">
                        {t(`permissions.${permission}.help`)}
                      </Typography>
                    </Box>
                  }
                />
              ))}
            </FormGroup>
          </Box>
        ))}
        {children}
      </AccordionDetails>
    </Accordion>
  );
}
