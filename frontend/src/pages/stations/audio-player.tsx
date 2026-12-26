import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";

/**
 * Plays a file of the server. Its address carries an access token that expires
 * long before a recorded show ends, so a failed request is repeated with the
 * current token from the place it stopped. The address must not change before
 * that: a new one starts the playback over.
 */
export function AudioPlayer({ url: current, failedMessage }: { url: string; failedMessage: string }) {
  const { t } = useTranslation();
  const [src, setSrc] = useState(current);
  const [failed, setFailed] = useState(false);
  const position = useRef(0);

  const retry = () => {
    setFailed(false);
    setSrc(current);
  };

  if (failed) {
    return (
      <Alert
        severity="error"
        action={
          <Button color="inherit" size="small" onClick={retry}>
            {t("errors:retry")}
          </Button>
        }
      >
        {failedMessage}
      </Alert>
    );
  }

  return (
    <Box
      component="audio"
      controls
      autoPlay
      src={src}
      sx={{ width: "100%", display: "block" }}
      onLoadedMetadata={(e) => {
        if (position.current > 0) e.currentTarget.currentTime = position.current;
      }}
      onError={(e) => {
        position.current = e.currentTarget.currentTime;
        if (src === current) setFailed(true);
        else setSrc(current);
      }}
    />
  );
}
