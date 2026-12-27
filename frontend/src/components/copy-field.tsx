import Box from "@mui/material/Box";
import Typography from "@mui/material/Typography";
import { CopyButton } from "@/components/copy-button";

/** A value to type or paste somewhere else. */
export function CopyField({ label, value }: { label: string; value: string }) {
  return (
    <Box
      role="group"
      aria-label={label}
      sx={{
        display: "flex",
        alignItems: "center",
        gap: 1,
        minWidth: 0,
        border: 1,
        borderColor: "divider",
        borderRadius: 2,
        pl: 1.5,
        pr: 0.5,
        py: 0.5,
      }}
    >
      <Box sx={{ minWidth: 0 }}>
        <Typography variant="caption" color="text.secondary" component="div">
          {label}
        </Typography>
        <Typography variant="body2" sx={{ fontFamily: "monospace", wordBreak: "break-all" }}>
          {value}
        </Typography>
      </Box>
      <CopyButton text={value} />
    </Box>
  );
}
