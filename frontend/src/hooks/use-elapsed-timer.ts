import { useCallback, useEffect, useRef, useState } from "react";
import type { StreamStatus } from "@/types";

/** Seconds since the current song, or the DJ's show, went on air. */
export function useElapsedTimer(streamStatus: StreamStatus | null | undefined) {
  const [elapsed, setElapsed] = useState(0);
  const previousTrack = useRef<string | null>(undefined);
  const previousPlaying = useRef<boolean | null>(null);
  const durationRef = useRef(0);
  // Browsers slow down timers of hidden tabs, so ticks are not counted: the
  // time is measured from the moment `seconds` was known to be right.
  const anchor = useRef({ seconds: 0, at: 0 });
  const readClock = useCallback(() => {
    const seconds = anchor.current.seconds + Math.round((Date.now() - anchor.current.at) / 1000);
    return durationRef.current > 0 ? Math.min(seconds, durationRef.current) : seconds;
  }, []);

  useEffect(() => {
    if (!streamStatus) return;
    const track = streamStatus.live?.broadcast_id ?? streamStatus.queue_item_id;
    const songChanged = track !== previousTrack.current;
    // stopped/paused -> playing with the same track (e.g. restart resumes
    // the persisted cursor): the backend clock starts over, so resync.
    const restarted = previousPlaying.current === false && streamStatus.playing;
    const current = previousPlaying.current ? readClock() : anchor.current.seconds;
    durationRef.current = streamStatus.duration;
    previousTrack.current = track;
    previousPlaying.current = streamStatus.playing;
    // Same track, still playing, but the backend clock jumped backwards
    // (fresh replace after restart/rebuild): trust it instead of ticking
    // on from a stale pre-restart timestamp. Forward jumps are ignored —
    // a lagging duplicate status must not fast-forward the clock.
    const jumpedBack = streamStatus.elapsed + 3 < current;
    const next = songChanged || restarted || jumpedBack ? streamStatus.elapsed : current;
    anchor.current = { seconds: next, at: Date.now() };
    setElapsed(next);
  }, [streamStatus, readClock]);

  useEffect(() => {
    if (!streamStatus?.playing) return;
    const id = setInterval(() => setElapsed(readClock()), 1000);
    return () => clearInterval(id);
  }, [streamStatus?.playing, readClock]);

  return elapsed;
}
