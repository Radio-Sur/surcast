import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import type { Permission } from "@/types/accounts";
import { type PermissionGroup, PermissionSection } from "./permission-section";

/** Permissions on one station or playlist. */
export interface Grant<P extends Permission> {
  id: string;
  permissions: P[];
}

interface Texts {
  every: string;
  everyHelp: string;
  single: string;
  singleHelp: string;
  /** Instead of `singleHelp` while there is nothing to choose from. */
  none: string;
  /** Why some permissions of a single one are locked. */
  inherits: string;
  add: string;
  choose: string;
  remove: string;
}

/** Permissions on all stations and on chosen ones, or on playlists. */
export function GrantSections<P extends Permission>({
  texts,
  groups,
  view,
  objects,
  every,
  grants,
  onEveryChange,
  onGrantsChange,
}: {
  texts: Texts;
  groups: readonly PermissionGroup<P>[];
  /** What a newly added one starts with. */
  view: P;
  objects: { id: string; name: string }[] | undefined;
  every: P[];
  grants: Grant<P>[];
  onEveryChange: (permissions: P[]) => void;
  onGrantsChange: (grants: Grant<P>[]) => void;
}) {
  // Long lists stay readable: only what was added just now is open.
  const [saved] = useState(() => grants.map(({ id }) => id));
  const available = (objects ?? []).filter(({ id }) => !grants.some((grant) => grant.id === id));

  return (
    <>
      <PermissionSection
        title={texts.every}
        help={texts.everyHelp}
        groups={groups}
        selected={every}
        defaultExpanded
        onChange={onEveryChange}
      />

      <Box>
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {texts.single}
        </Typography>
        <Typography variant="body2" color="text.secondary">
          {objects?.length === 0 ? texts.none : texts.singleHelp}
        </Typography>
      </Box>
      {grants.map(({ id, permissions }) => (
        <PermissionSection
          key={id}
          title={objects?.find((object) => object.id === id)?.name ?? "…"}
          help={every.length > 0 ? texts.inherits : undefined}
          groups={groups}
          selected={permissions}
          inherited={every}
          defaultExpanded={!saved.includes(id)}
          onChange={(next) =>
            onGrantsChange(grants.map((grant) => (grant.id === id ? { id, permissions: next } : grant)))
          }
        >
          <Button
            color="error"
            sx={{ alignSelf: "flex-start" }}
            onClick={() => onGrantsChange(grants.filter((grant) => grant.id !== id))}
          >
            {texts.remove}
          </Button>
        </PermissionSection>
      ))}
      {available.length > 0 && (
        <TextField
          select
          label={texts.add}
          value=""
          onChange={(e) => onGrantsChange([...grants, { id: e.target.value, permissions: [view] }])}
          slotProps={{ select: { native: true }, inputLabel: { shrink: true } }}
        >
          <option value="">{texts.choose}</option>
          {available.map(({ id, name }) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </TextField>
      )}
    </>
  );
}
