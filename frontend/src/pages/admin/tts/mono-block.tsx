import Box from "@mui/material/Box";

/** Multi-line machine text (errors, code) shown exactly as received. */
export function MonoBlock({ children }: { children: string }) {
  return (
    <Box
      component="pre"
      sx={{
        m: 0,
        p: 1.5,
        maxHeight: 320,
        overflow: "auto",
        borderRadius: 2,
        bgcolor: "action.hover",
        color: "text.primary",
        fontFamily: "monospace",
        fontSize: 13,
        whiteSpace: "pre-wrap",
        overflowWrap: "anywhere",
      }}
    >
      {children}
    </Box>
  );
}
