import { type RefObject, useEffect, useRef, useState } from "react";
import { cad, PLAYBACK_EVENT, type Playback } from "./cad";

const clock = (s: number) => {
  const whole = Math.floor(s);
  const tenths = Math.floor((s - whole) * 10 + 1e-6);
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}.${tenths}`;
};

/**
 * The bar of a 3D view's film (`cad.view3d.play`): play or pause, the
 * time line, loop, close. Shown while the view has one. The view tells when
 * something changes; the time is read every frame only while it plays.
 */
export function FilmBar({
  canvasRef,
  keyRef,
}: {
  canvasRef: RefObject<HTMLCanvasElement | null>;
  /** The view's key. */
  keyRef: RefObject<string>;
}) {
  const [film, setFilm] = useState<Playback | null>(null);
  // Was it playing when the time line was taken hold of? Then it goes on.
  const resume = useRef(false);
  // Ask the view now, not when its next frame is drawn.
  const readNow = useRef(() => {});

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let frame = 0;
    const read = () => {
      cancelAnimationFrame(frame);
      if (!keyRef.current) return;
      try {
        const now = cad.view3d.playback(keyRef.current);
        setFilm(now);
        if (now?.playing) frame = requestAnimationFrame(read);
      } catch {
        setFilm(null); // The view stopped.
      }
    };
    readNow.current = read;
    canvas.addEventListener(PLAYBACK_EVENT, read);
    return () => {
      cancelAnimationFrame(frame);
      canvas.removeEventListener(PLAYBACK_EVENT, read);
    };
  }, [canvasRef, keyRef]);

  if (!film) return null;
  const key = keyRef.current;
  /** Is it playing? The view knows; `film` can be a frame old. */
  const playing = () => cad.view3d.playback(key)?.playing ?? false;
  const act = (what: () => void) => () => {
    what();
    readNow.current();
  };
  const play = () => cad.view3d.play(undefined, key);
  const pause = () => cad.view3d.pause(key);
  return (
    <div className="film-bar">
      <button
        type="button"
        className="view-button"
        aria-label={film.playing ? "Pause" : "Play"}
        onClick={act(() => (playing() ? pause() : play()))}
      >
        {film.playing ? "Pause" : "Play"}
      </button>
      <input
        type="range"
        aria-label="Time"
        min={0}
        max={film.duration}
        step={1 / film.fps}
        value={film.time}
        onPointerDown={act(() => {
          resume.current = playing();
          pause();
        })}
        onPointerUp={act(() => {
          if (resume.current) play();
          resume.current = false;
        })}
        onChange={(e) => {
          cad.view3d.seek(Number(e.target.value), key);
          readNow.current();
        }}
      />
      <span className="film-time">
        {clock(film.time)} / {clock(film.duration)}
      </span>
      <button
        type="button"
        className={`view-button${film.loop ? " active" : ""}`}
        aria-pressed={film.loop}
        onClick={act(() => cad.view3d.loop(!film.loop, key))}
      >
        Loop
      </button>
      <button
        type="button"
        className="view-button"
        onClick={act(() => cad.view3d.closeFilm(key))}
      >
        Close
      </button>
    </div>
  );
}
