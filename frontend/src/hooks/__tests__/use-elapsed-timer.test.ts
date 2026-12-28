import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useElapsedTimer } from "@/hooks/use-elapsed-timer";
import { fakeLiveStreamStatus } from "@/mocks/data";

function makeStatus(overrides: Partial<import("@/types").StreamStatus> = {}): import("@/types").StreamStatus {
  return {
    playing: false,
    queue_item_id: "a",
    song_index: 0,
    total: 0,
    elapsed: 0,
    title: "",
    artist: "",
    artists: [],
    duration: 300,
    live: null,
    recovering: false,
    emergency: null,
    ...overrides,
  };
}

describe("useElapsedTimer", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("returns 0 when no stream status", () => {
    const { result } = renderHook(() => useElapsedTimer(null));
    expect(result.current).toBe(0);
  });

  it("returns 0 when stream status is undefined", () => {
    const { result } = renderHook(() => useElapsedTimer(undefined));
    expect(result.current).toBe(0);
  });

  it("uses elapsed from stream status", () => {
    const { result } = renderHook(() => useElapsedTimer(makeStatus({ elapsed: 42 })));
    expect(result.current).toBe(42);
  });

  it("increments elapsed every second when playing", () => {
    const { result } = renderHook(() => useElapsedTimer(makeStatus({ playing: true, elapsed: 0 })));

    act(() => {
      vi.advanceTimersByTime(3000);
    });

    expect(result.current).toBe(3);
  });

  it("caps elapsed at duration", () => {
    const { result } = renderHook(() => useElapsedTimer(makeStatus({ playing: true, elapsed: 0, duration: 3 })));

    act(() => {
      vi.advanceTimersByTime(5000);
    });

    expect(result.current).toBe(3);
  });

  it("resets when the queue item changes", () => {
    const { result, rerender } = renderHook(({ status }) => useElapsedTimer(status), {
      initialProps: { status: makeStatus({ playing: true, elapsed: 0 }) },
    });

    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(result.current).toBe(2);

    rerender({ status: makeStatus({ playing: true, elapsed: 0, queue_item_id: "b" }) });
    expect(result.current).toBe(0);
  });

  it("keeps ticking when a played TTS block before the song disappears", () => {
    const { result, rerender } = renderHook(({ status }) => useElapsedTimer(status), {
      initialProps: { status: makeStatus({ playing: true, elapsed: 5, song_index: 2 }) },
    });

    rerender({ status: makeStatus({ playing: true, elapsed: 4, song_index: 1 }) });
    expect(result.current).toBe(5);
  });

  it("resyncs when the backend clock jumps backwards on the same track", () => {
    const { result, rerender } = renderHook(({ status }) => useElapsedTimer(status), {
      initialProps: { status: makeStatus({ playing: true, elapsed: 83, song_index: 2 }) },
    });
    expect(result.current).toBe(83);

    // Restart rebuilds the pipeline on the same cursor: fresh 0 must win
    // over the ticking stale timestamp instead of playing from 83.
    rerender({ status: makeStatus({ playing: true, elapsed: 0, song_index: 2 }) });
    expect(result.current).toBe(0);
  });

  it("resyncs on stopped to playing transition with the same track", () => {
    const { result, rerender } = renderHook(({ status }) => useElapsedTimer(status), {
      initialProps: { status: makeStatus({ playing: false, elapsed: 0, song_index: 1 }) },
    });
    expect(result.current).toBe(0);

    rerender({ status: makeStatus({ playing: true, elapsed: 0, song_index: 1 }) });
    expect(result.current).toBe(0);

    act(() => {
      vi.advanceTimersByTime(2000);
    });
    expect(result.current).toBe(2);
  });

  it("ignores lagging duplicate statuses jumping forward", () => {
    const { result, rerender } = renderHook(({ status }) => useElapsedTimer(status), {
      initialProps: { status: makeStatus({ playing: true, elapsed: 5, song_index: 0 }) },
    });

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(result.current).toBe(6);

    // A stale duplicate claiming elapsed 40 must not fast-forward the clock.
    rerender({ status: makeStatus({ playing: true, elapsed: 40, song_index: 0 }) });
    expect(result.current).toBe(6);
  });

  it("follows the show while a DJ is on air and the next song after it", () => {
    const live = fakeLiveStreamStatus({ broadcast_id: "b1" }, { elapsed: 3600 });
    const { result, rerender } = renderHook(({ status }) => useElapsedTimer(status), {
      initialProps: { status: makeStatus({ playing: true, elapsed: 100 }) },
    });
    rerender({ status: live });
    expect(result.current).toBe(3600);
    act(() => {
      vi.advanceTimersByTime(5000);
    });
    // A new title is not a new show, and the show has no length to stop at.
    rerender({ status: fakeLiveStreamStatus({ broadcast_id: "b1", title: "Next" }, { elapsed: 3604 }) });
    expect(result.current).toBe(3605);
    rerender({ status: makeStatus({ playing: true, elapsed: 0, queue_item_id: "next" }) });
    expect(result.current).toBe(0);
  });

  it("catches up after the browser held back its timers", () => {
    const status = fakeLiveStreamStatus({}, { elapsed: 10 });
    const { result } = renderHook(() => useElapsedTimer(status));
    vi.setSystemTime(Date.now() + 60_000);
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(result.current).toBe(71);
  });

  it("stops incrementing when not playing", () => {
    const { result, rerender } = renderHook(({ status }) => useElapsedTimer(status), {
      initialProps: { status: makeStatus({ playing: true, elapsed: 0 }) },
    });

    act(() => {
      vi.advanceTimersByTime(3000);
    });
    expect(result.current).toBe(3);

    rerender({ status: makeStatus({ playing: false, elapsed: 3 }) });
    act(() => {
      vi.advanceTimersByTime(5000);
    });
    expect(result.current).toBe(3);
  });
});
