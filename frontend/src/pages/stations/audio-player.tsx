import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

/** A place to play from. A new object asks again, also for the same place. */
export interface Seek {
  seconds: number;
}

/**
 * Plays a file of the server. Its address carries an access token that expires
 * long before a recorded show ends, so a failed request is repeated with the
 * current token from the place it stopped. The address must not change before
 * that: a new one starts the playback over.
 */
export function AudioPlayer({
  url: current,
  failedMessage,
  seek,
}: {
  url: string;
  failedMessage: string;
  seek?: Seek;
}) {
  const { t } = useTranslation();
  const [src, setSrc] = useState(current);
  const [failed, setFailed] = useState(false);
  const audio = useRef<HTMLAudioElement>(null);
  /** Where to go once the file is loaded. */
  const position = useRef(0);

  useEffect(() => {
    if (!seek) return;
    const element = audio.current;
    if (element && element.readyState >= HTMLMediaElement.HAVE_METADATA) {
      element.currentTime = seek.seconds;
      // The controls show it when the browser refuses.
      element.play().catch(() => {});
    } else {
      position.current = seek.seconds;
      setFailed(false);
    }
  }, [seek]);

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
      ref={audio}
      component="audio"
      controls
      autoPlay
      src={src}
      sx={{ width: "100%", display: "block" }}
      onLoadedMetadata={(e) => {
        if (position.current > 0) e.currentTarget.currentTime = position.current;
        position.current = 0;
      }}
      onError={(e) => {
        // Before the file is loaded, the place it should start from still counts.
        position.current = e.currentTarget.currentTime || position.current;
        if (src === current) setFailed(true);
        else setSrc(current);
      }}
    />
  );
}
