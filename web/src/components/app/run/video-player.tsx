import { Download, Pause, Play } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import { Panel } from "#/components/app/page";
import { PlayerButton } from "#/components/app/run/browser";
import { size } from "#/components/app/run/common";
import { Button } from "#/components/ui/button";
import { playhead } from "#/lib/format";

/**
 * A recorded video with its own controls: the first frame as its poster, a
 * timeline that is a keyboard slider, the time in the run's own format and
 * what the file is.
 */
export function VideoPlayer({
  src,
  name,
  bytes,
  label,
  expiresAt,
}: {
  src: string;
  name: string;
  bytes: number;
  /** What the video shows, for its accessible name. */
  label: string;
  expiresAt?: string | null;
}) {
  const video = useRef<HTMLVideoElement>(null);
  // A WebM written as it was recorded may not say how long it is until the
  // browser has looked at its end, so the player seeks there once to learn.
  const probing = useRef(false);
  // The seek that paints the poster is the player's, not the viewer's: the
  // time still reads zero after it, and playing starts from the beginning.
  const posting = useRef(false);
  const onPoster = useRef(false);
  const [duration, setDuration] = useState<number>();
  const [current, setCurrent] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [resolution, setResolution] = useState<{ width: number; height: number }>();
  const [failed, setFailed] = useState(false);
  const expired = expiresAt != null && new Date(expiresAt).getTime() <= Date.now();

  useEffect(() => {
    if (!playing) return;
    let frame = 0;
    const tick = () => {
      if (video.current) setCurrent(video.current.currentTime);
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [playing]);

  const learned = useCallback((element: HTMLVideoElement) => {
    if (!Number.isFinite(element.duration)) return false;
    probing.current = false;
    setDuration(element.duration);
    // A recording starts on a blank page, so the poster is a moment in.
    posting.current = true;
    onPoster.current = true;
    element.currentTime = Math.min(1, element.duration / 4);
    return true;
  }, []);

  const onMetadata = () => {
    const element = video.current;
    if (!element) return;
    setResolution({ width: element.videoWidth, height: element.videoHeight });
    if (!learned(element)) {
      probing.current = true;
      element.currentTime = Number.MAX_SAFE_INTEGER;
    }
  };

  const seek = (seconds: number) => {
    const element = video.current;
    if (!element || duration === undefined) return;
    const to = Math.min(duration, Math.max(0, seconds));
    posting.current = false;
    onPoster.current = false;
    element.currentTime = to;
    setCurrent(to);
  };

  const toggle = () => {
    const element = video.current;
    if (!element || duration === undefined) return;
    if (element.paused) {
      if (onPoster.current || element.ended || element.currentTime >= duration) element.currentTime = 0;
      posting.current = false;
      onPoster.current = false;
      void element.play();
    } else element.pause();
  };

  const seekFromPointer = (event: PointerEvent<HTMLDivElement>) => {
    if (duration === undefined) return;
    const rect = event.currentTarget.getBoundingClientRect();
    seek(((event.clientX - rect.left) / rect.width) * duration);
  };

  const onKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (duration === undefined) return;
    if (event.key === " ") toggle();
    else if (event.key === "ArrowRight") seek(current + 1);
    else if (event.key === "ArrowLeft") seek(current - 1);
    else if (event.key === "PageUp") seek(current + 10);
    else if (event.key === "PageDown") seek(current - 10);
    else if (event.key === "Home") seek(0);
    else if (event.key === "End") seek(duration);
    else return;
    event.preventDefault();
  };

  const facts = [resolution && `${resolution.width} × ${resolution.height}`, size(bytes)].filter(Boolean);
  const at = duration ? `${Math.min(100, (current / duration) * 100)}%` : "0%";

  return (
    <Panel className="overflow-hidden">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b px-3 py-2">
        <span className="min-w-0 truncate font-mono type-meta">{name}</span>
        <span className="type-meta text-faint tabular-nums">{facts.join(", ")}</span>
        {expired ? (
          <span className="ml-auto type-meta text-faint">Expired</span>
        ) : (
          <Button variant="outline" size="sm" className="ml-auto" asChild>
            <a href={src} download={name}>
              <Download /> Download
            </a>
          </Button>
        )}
      </div>
      {!expired && failed && (
        <p className="px-3 py-6 text-center text-muted-foreground">
          The video could not be loaded. It may no longer be kept; download it to try again.
        </p>
      )}
      {!expired && !failed && (
        <>
          <div
            className="relative bg-sunken"
            style={{ aspectRatio: resolution ? `${resolution.width} / ${resolution.height}` : "16 / 9" }}
          >
            <video
              ref={video}
              src={src}
              preload="metadata"
              playsInline
              aria-label={label}
              className="size-full cursor-pointer object-contain"
              onClick={toggle}
              onLoadedMetadata={onMetadata}
              onError={() => setFailed(true)}
              onDurationChange={(event) => probing.current && learned(event.currentTarget)}
              onTimeUpdate={(event) => {
                if (probing.current) learned(event.currentTarget);
                else if (posting.current) {
                  posting.current = false;
                  setCurrent(0);
                } else setCurrent(event.currentTarget.currentTime);
              }}
              onPlay={() => setPlaying(true)}
              onPause={() => setPlaying(false)}
              onEnded={() => {
                setPlaying(false);
                if (duration !== undefined) setCurrent(duration);
              }}
            >
              <track kind="captions" />
            </video>
          </div>
          <div
            role="toolbar"
            tabIndex={0}
            aria-label="Video controls"
            className="flex items-center gap-2 border-t px-3 py-2"
            onKeyDown={onKey}
          >
            <PlayerButton label={playing ? "Pause" : "Play"} onClick={toggle} disabled={duration === undefined}>
              {playing ? <Pause /> : <Play />}
            </PlayerButton>
            <div
              role="slider"
              tabIndex={duration === undefined ? -1 : 0}
              aria-label={`Time in ${label}`}
              aria-valuemin={0}
              aria-valuemax={Math.round((duration ?? 0) * 1000)}
              aria-valuenow={Math.round(current * 1000)}
              aria-valuetext={`${playhead(current, duration ?? 0)} of ${playhead(duration ?? 0, duration ?? 0)}`}
              aria-disabled={duration === undefined || undefined}
              onPointerDown={(event) => {
                event.currentTarget.setPointerCapture(event.pointerId);
                seekFromPointer(event);
              }}
              onPointerMove={(event) => event.buttons === 1 && seekFromPointer(event)}
              className="relative h-6 flex-1 cursor-pointer touch-none rounded-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            >
              <span aria-hidden className="absolute inset-x-0 top-1/2 h-1 -translate-y-1/2 rounded-full bg-border" />
              <span
                aria-hidden
                className="absolute top-1/2 left-0 h-1 -translate-y-1/2 rounded-full bg-foreground"
                style={{ width: at }}
              />
              <span
                aria-hidden
                className="absolute top-0.5 bottom-0.5 w-0.5 -translate-x-1/2 rounded-full bg-foreground"
                style={{ left: at }}
              />
            </div>
            <span className="shrink-0 type-meta text-faint tabular-nums">
              {duration === undefined
                ? "Loading…"
                : `${playhead(current, duration)} of ${playhead(duration, duration)}`}
            </span>
          </div>
        </>
      )}
    </Panel>
  );
}
