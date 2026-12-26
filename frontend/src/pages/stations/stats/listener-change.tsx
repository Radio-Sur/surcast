import Box from "@mui/material/Box";
import { useTranslation } from "react-i18next";

/** A gain or loss of listeners, e.g. `+3`. */
export function ListenerChange({ value }: { value: number }) {
  const { i18n } = useTranslation();
  const rounded = Math.round(value * 10) / 10;
  const color = rounded > 0 ? "success.main" : rounded < 0 ? "error.main" : "text.secondary";
  return (
    <Box component="span" sx={{ color, fontWeight: 600, whiteSpace: "nowrap" }}>
      {new Intl.NumberFormat(i18n.language, { signDisplay: "exceptZero" }).format(rounded)}
    </Box>
  );
}
