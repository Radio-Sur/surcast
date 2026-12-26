import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import FormControlLabel from "@mui/material/FormControlLabel";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { levelLabel, levelOf, SCOPE_AREAS, scopeOf, withLevel } from "@/lib/token-scopes";
import type { Scope } from "@/types/api-keys";

const DELETE: Scope = "library:delete";

/**
 * The rights of a token by area. What the account itself cannot do is locked,
 * unless the token has it from before.
 */
export function ScopeTable({
  scopes,
  usable,
  onChange,
}: {
  scopes: Scope[];
  usable: Scope[];
  onChange: (scopes: Scope[]) => void;
}) {
  const { t } = useTranslation("api-keys");
  const isLocked = (scope: Scope | null) => scope !== null && !usable.includes(scope) && !scopes.includes(scope);
  // A token needs at least one scope, and every scope includes this one.
  const change = (next: Scope[]) => onChange(next.length > 0 ? next : ["metadata:read"]);

  return (
    <Box component="ul" aria-label={t("areas_label")} sx={{ m: 0, p: 0, listStyle: "none" }}>
      {SCOPE_AREAS.map(({ name, levels }) => {
        const unavailable = levels.every((level) => level === "none" || isLocked(scopeOf(name, level)));
        return (
          <Box
            key={name}
            component="li"
            sx={{
              display: "flex",
              flexWrap: "wrap",
              alignItems: "center",
              justifyContent: "space-between",
              columnGap: 2,
              rowGap: 1,
              py: 1.5,
              borderTop: 1,
              borderColor: "divider",
            }}
          >
            <Box sx={{ flex: "1 1 260px", minWidth: 0 }}>
              <Typography sx={{ fontWeight: 600 }}>{t(`areas.${name}.label`)}</Typography>
              <Typography variant="body2" color="text.secondary">
                {t(`areas.${name}.help`)}
              </Typography>
              {unavailable && (
                <Typography variant="body2" color="warning.main">
                  {t("unavailable")}
                </Typography>
              )}
              {name === "library" && (
                <FormControlLabel
                  disabled={isLocked(DELETE)}
                  control={
                    <Checkbox
                      size="small"
                      checked={scopes.includes(DELETE)}
                      onChange={(e) =>
                        change(e.target.checked ? [...scopes, DELETE] : scopes.filter((scope) => scope !== DELETE))
                      }
                    />
                  }
                  label={t("library_delete")}
                />
              )}
            </Box>
            <ToggleButtonGroup
              exclusive
              size="small"
              color="primary"
              aria-label={t(`areas.${name}.label`)}
              value={levelOf(scopes, name)}
              onChange={(_, level) => level && change(withLevel(scopes, name, level))}
            >
              {levels.map((level) => (
                <ToggleButton
                  key={level}
                  value={level}
                  disabled={isLocked(scopeOf(name, level))}
                  sx={{ textTransform: "none" }}
                >
                  {t(`levels.${levelLabel(name, level)}`)}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
          </Box>
        );
      })}
    </Box>
  );
}
